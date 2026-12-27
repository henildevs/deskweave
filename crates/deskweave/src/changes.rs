// SPDX-License-Identifier: GPL-3.0-only

//! Tells a watcher which parts of the state have changed. Never what: it asks for that.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Notify, watch};

use crate::json::json;

pub const TOPICS: [&str; 6 + cfg!(feature = "screen") as usize] = [
    "devices",
    "files",
    "clipboard",
    "kvm",
    "notifications",
    "settings",
    #[cfg(feature = "screen")]
    "screen",
];
pub const DEVICES: usize = 0;
pub const FILES: usize = 1;
pub const CLIPBOARD: usize = 2;
pub const KVM: usize = 3;
pub const NOTIFICATIONS: usize = 4;
pub const SETTINGS: usize = 5;
#[cfg(feature = "screen")]
pub const SCREEN: usize = 6;

/// So a transfer costs at most four lines a second.
const PAUSE: Duration = Duration::from_millis(250);

/// Devices without a link that should get something now, by [`crate::devices::Registry::want`].
#[derive(Debug, Default)]
pub struct Wanted {
    pub devices: RefCell<HashSet<String>>,
    pub news: Notify,
}

/// A counter for each topic. All clones are the same one.
#[derive(Debug, Clone, Default)]
pub struct Changes {
    counts: watch::Sender<[u64; TOPICS.len()]>,
    pub wanted: Rc<Wanted>,
}

impl Changes {
    pub fn mark(&self, topic: usize) {
        // A new watcher asks for everything first.
        if self.counts.receiver_count() == 0 {
            return;
        }
        self.counts.send_modify(|counts| counts[topic] += 1);
    }

    pub fn subscribe(&self) -> watch::Receiver<[u64; TOPICS.len()]> {
        self.counts.subscribe()
    }

    /// Writes to a watcher until it hangs up. The first line names every topic. While a write waits
    /// for a slow one, its changes are only counters.
    pub async fn tell(
        &self,
        front: &Notify,
        mut reader: impl AsyncBufRead + Unpin,
        mut writer: impl AsyncWrite + Unpin,
    ) {
        let mut counts = self.subscribe();
        let tell = async {
            let mut told = *counts.borrow_and_update();
            let mut line = json!({ "changed": TOPICS });
            // Not `format!`: that would bring a second way to write JSON into the program.
            while let Ok(mut text) = serde_json::to_vec(&line) {
                text.push(b'\n');
                if writer.write_all(&text).await.is_err() {
                    break;
                }
                tokio::time::sleep(PAUSE).await;
                line = tokio::select! {
                    _ = counts.changed() => {
                        let now = *counts.borrow_and_update();
                        let is_new = |i: &usize| told[*i] != now[*i];
                        let new = (0..TOPICS.len()).filter(is_new).map(|i| TOPICS[i]);
                        let new: Vec<&str> = new.collect();
                        told = now;
                        json!({ "changed": new })
                    }
                    () = front.notified() => json!({ "front": true }),
                };
            }
        };
        let hangs_up = async {
            while let Ok(bytes) = reader.fill_buf().await
                && !bytes.is_empty()
            {
                let length = bytes.len();
                reader.consume(length);
            }
        };
        tokio::select! {
            () = tell => {}
            () = hangs_up => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{BufReader, empty};
    use tokio::time::{Instant, timeout};

    use super::*;

    /// The changes meanwhile are counters: one line names them, however many they were.
    #[tokio::test]
    async fn a_watcher_that_does_not_read_costs_no_memory() {
        let (changes, front) = (Changes::default(), Notify::new());
        let (ours, theirs) = tokio::io::duplex(16);
        let (input, _still_there) = tokio::io::duplex(16);
        let told = changes.tell(&front, BufReader::new(input), ours);
        let read = async {
            tokio::time::sleep(PAUSE).await;
            for _ in 0..100_000 {
                changes.mark(FILES);
                changes.mark(KVM);
            }
            let mut lines = BufReader::new(theirs).lines();
            let mut line = async || lines.next_line().await.expect("read").expect("a line");
            let all = json!({ "changed": TOPICS }).to_string();
            assert_eq!(line().await, all);
            assert_eq!(line().await, r#"{"changed":["files","kvm"]}"#);
            assert!(timeout(3 * PAUSE, line()).await.is_err(), "a third line");
        };
        tokio::select! {
            () = told => panic!("it ended"),
            () = read => {}
        }
    }

    #[tokio::test]
    async fn no_more_than_four_lines_a_second() {
        let (changes, front) = (Changes::default(), Notify::new());
        let (ours, theirs) = tokio::io::duplex(4096);
        let (input, _still_there) = tokio::io::duplex(16);
        let start = Instant::now();
        let change = async {
            while start.elapsed() < 4 * PAUSE {
                changes.mark(FILES);
                tokio::task::yield_now().await;
            }
        };
        tokio::select! {
            () = changes.tell(&front, BufReader::new(input), ours) => panic!("it ended"),
            () = change => {}
        }
        let elapsed = start.elapsed();
        let mut lines = BufReader::new(theirs).lines();
        let mut count = 0;
        while lines.next_line().await.expect("read").is_some() {
            count += 1;
        }
        let most = 1 + elapsed.as_millis() / PAUSE.as_millis();
        assert!((2..=most).contains(&count), "{count} lines in {elapsed:?}");
    }

    #[tokio::test]
    async fn it_ends_with_the_watcher() {
        let (changes, front) = (Changes::default(), Notify::new());
        let tell = changes.tell(&front, empty(), tokio::io::sink());
        timeout(Duration::from_secs(10), tell)
            .await
            .expect("the end");
    }
}
