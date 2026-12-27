// SPDX-License-Identifier: GPL-3.0-only

//! A program that watches the daemon, as the window does.

use std::io::{BufRead, BufReader, ErrorKind, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::time::Duration;

use deskweave_core::ipc::{self, ErrorBody, Request};
#[cfg(windows)]
use deskweave_core::pipe::Pipe as UnixStream;
use serde_json::{Value, json};

use super::{DaemonGuard, WAIT_TIMEOUT};

const TOPICS: [&str; 6 + cfg!(feature = "screen") as usize] = [
    "devices",
    "files",
    "clipboard",
    "kvm",
    "notifications",
    "settings",
    #[cfg(feature = "screen")]
    "screen",
];
/// Longer than the pause between two lines. Only for lines that must not come: on a slow computer a
/// test may miss one, but it never fails for it.
const QUIET: Duration = Duration::from_millis(500);

pub struct Watcher(pub BufReader<UnixStream>);

impl Watcher {
    /// Has read the first line, which names all topics.
    pub fn start(daemon: &DaemonGuard, args: Value) -> Result<Self, ErrorBody> {
        let stream = UnixStream::connect(daemon.socket_path()).expect("connect");
        let mut watcher = Self(BufReader::new(stream));
        let args = args.as_object().cloned().expect("a map");
        let (id, cmd) = (7, "watch".to_owned());
        let request = ipc::encode_request(&Request { id, cmd, args });
        watcher.0.get_mut().write_all(&request).expect("write");
        let answer = watcher.read(WAIT_TIMEOUT).expect("an answer");
        let answer = ipc::decode_response(answer.as_bytes()).expect("decode");
        assert_eq!(answer.id, 7);
        if let Some(error) = answer.error {
            return Err(error);
        }
        assert_eq!(answer.result, Some(json!({ "topics": TOPICS })));
        assert_eq!(watcher.line(), Some(json!({ "changed": TOPICS })));
        Ok(watcher)
    }

    fn read(&mut self, wait: Duration) -> Option<String> {
        self.0.get_ref().set_read_timeout(Some(wait)).expect("set");
        let mut line = String::new();
        match self.0.read_line(&mut line) {
            Ok(0) => panic!("the daemon hung up"),
            Ok(_) => Some(line),
            Err(e) if [ErrorKind::WouldBlock, ErrorKind::TimedOut].contains(&e.kind()) => None,
            Err(e) => panic!("{e}"),
        }
    }

    /// The next line. No line may say more than which topics have changed.
    fn line_in(&mut self, wait: Duration) -> Option<Value> {
        let line: Value = serde_json::from_str(&self.read(wait)?).expect("JSON");
        let fields = line.as_object().expect("an object");
        assert_eq!(fields.len(), 1, "{line}");
        if let Some(changed) = fields.get("changed") {
            let changed = changed.as_array().expect("a list");
            assert!(!changed.is_empty() && changed.iter().all(|t| TOPICS.iter().any(|x| t == x)));
        } else {
            assert_eq!(line, json!({ "front": true }));
        }
        Some(line)
    }

    pub fn line(&mut self) -> Option<Value> {
        self.line_in(WAIT_TIMEOUT)
    }

    /// Waits until a line names this topic.
    pub fn hears(&mut self, topic: &str) {
        loop {
            let line = self.line().unwrap_or_else(|| panic!("no line for {topic}"));
            let changed = line["changed"].as_array();
            if changed.is_some_and(|all| all.iter().any(|t| t == topic)) {
                return;
            }
        }
    }

    /// All lines until there is none for a while.
    pub fn lines(&mut self) -> Vec<Value> {
        std::iter::from_fn(|| self.line_in(QUIET)).collect()
    }

    /// Waits until lines have named each of these topics, and none another one. Returns how many
    /// lines it took, with those that came for a while after.
    pub fn hears_only(&mut self, topics: &[&str]) -> usize {
        let (mut left, mut count) = (topics.to_vec(), 0);
        loop {
            let line = if left.is_empty() {
                self.line_in(QUIET)
            } else {
                let line = self.line();
                assert!(line.is_some(), "no line for {left:?}");
                line
            };
            let Some(line) = line else {
                return count;
            };
            count += 1;
            for topic in line["changed"].as_array().expect("topics") {
                assert!(topics.iter().any(|t| topic == t), "{line}");
                left.retain(|t| topic != t);
            }
        }
    }
}
