// SPDX-License-Identifier: GPL-3.0-only

//! What there is to tell about dragged files: some came along with the pointer of another computer, ours were
//! let go over there, or ours were not sent. On Linux `dropped.rs` makes a pop-up of it.

use std::collections::VecDeque;
use std::time::Instant;

/// Of so many drags, the newest ones, something can still be told.
const MAX_DRAGS: usize = 8;

#[derive(Debug, Default)]
pub struct News {
    /// Goes up with each drag.
    pub number: u64,
    /// The oldest first.
    pub drags: VecDeque<Drag>,
    /// The disk is asked for the name of the receive folder: one question at a time.
    pub asks: bool,
}

#[derive(Debug)]
pub struct Drag {
    pub number: u64,
    pub about: About,
}

#[derive(Debug)]
pub enum About {
    Comes(Carried),
    /// Ours were let go on another computer.
    Goes(Carried),
    /// Ours were not sent, and why.
    Stays(String),
}

#[derive(Debug)]
pub struct Carried {
    /// The other computer.
    pub device: String,
    pub files: u64,
    /// When the button was let go. Only what begins soon after that is the drop.
    pub let_go: Option<Instant>,
    /// The name of the receive folder, as soon as the disk has said it.
    pub folder: Option<String>,
    pub job: Job,
}

/// Which transfer the files of a drag are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Job {
    /// It has not begun yet.
    #[default]
    Open,
    Is(u64),
    /// It did not begin in time.
    Never,
}

impl News {
    fn tell(&mut self, about: About) {
        self.number += 1;
        let number = self.number;
        self.drags.push_back(Drag { number, about });
        if self.drags.len() > MAX_DRAGS {
            self.drags.pop_front();
        }
    }

    /// Whether files that come from this device, or go there, can still be the ones of a drag.
    #[cfg(all(target_os = "linux", feature = "icon"))]
    pub fn waits(&self, device: &str, comes: bool) -> bool {
        self.drags.iter().any(|drag| match &drag.about {
            About::Comes(c) if comes => c.device == device && c.job == Job::Open,
            About::Goes(c) if !comes => c.device == device && c.job == Job::Open,
            _ => false,
        })
    }

    /// The pointer of `device` came in. `files`: how many it says that it brings.
    pub fn entered(&mut self, device: &str, files: Option<u64>) {
        self.left();
        if let Some(files) = files.filter(|n| (1..=super::carry::MAX_FILES as u64).contains(n)) {
            self.tell(About::Comes(carried(device, files, None)));
        }
    }

    /// `device` says what became of its files: they were let go here, or (0) none will come.
    pub fn let_go(&mut self, device: &str, files: u64, now: Instant) {
        let is_it = |d: &Drag| matches!(&d.about, About::Comes(c) if c.device == device);
        let Some(at) = self.drags.iter().rposition(is_it) else {
            return;
        };
        if files == 0 {
            self.drags.remove(at);
        } else if let About::Comes(c) = &mut self.drags[at].about {
            c.let_go.get_or_insert(now);
        }
    }

    /// Ours were let go on `device`.
    pub fn goes(&mut self, device: &str, files: u64, now: Instant) {
        self.tell(About::Goes(carried(device, files, Some(now))));
    }

    /// Nobody drives this computer any more. What was not let go here goes home with the pointer.
    pub fn left(&mut self) {
        let is_held = |d: &Drag| matches!(&d.about, About::Comes(c) if c.let_go.is_none());
        self.drags.retain(|drag| !is_held(drag));
    }

    /// Ours stay here. `device`: they were let go there already, but none has begun to go.
    pub fn stays(&mut self, device: Option<&str>, why: &str) {
        let is_it = |d: &Drag| matches!(&d.about, About::Goes(c) if Some(&*c.device) == device && c.job == Job::Open);
        if let Some(at) = self.drags.iter().rposition(is_it) {
            self.drags.remove(at);
        }
        self.tell(About::Stays(why.to_owned()));
    }
}

fn carried(device: &str, files: u64, let_go: Option<Instant>) -> Carried {
    Carried {
        device: device.to_owned(),
        files,
        let_go,
        folder: None,
        job: Job::Open,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::time::Duration;

    use super::super::tests::{PEER, Rig};
    use super::*;
    use crate::packet;

    /// The files of the newest drag, and whether they were let go here.
    fn coming(rig: &Rig) -> Option<(u64, bool)> {
        match rig.mgr.news.borrow().drags.back().map(|drag| &drag.about) {
            Some(About::Comes(c)) => Some((c.files, c.let_go.is_some())),
            _ => None,
        }
    }

    async fn enter(rig: &mut Rig, route: u32, files: Value) {
        let body = json!({ "route": route, "edge": "left", "files": files });
        rig.packet(packet::TYPE_KVM_ENTER, body).await;
    }

    async fn says(rig: &mut Rig, route: u32, files: Value) {
        let body = json!({ "route": route, "files": files });
        rig.packet(packet::TYPE_KVM_PING, body).await;
    }

    #[tokio::test]
    async fn only_a_number_that_makes_sense_is_a_drag() {
        let mut rig = Rig::new().await;
        let wrong = [
            json!(0),
            json!(10_001),
            json!(-1),
            json!(1.5),
            json!("3"),
            Value::Null,
        ];
        for (route, files) in (1..).zip(wrong) {
            enter(&mut rig, route, files.clone()).await;
            assert_eq!(coming(&rig), None, "{files}");
            assert_eq!(rig.mgr.pointer().0, "driven", "{files}");
        }
        for (route, files) in [(11, 1), (12, 10_000)] {
            enter(&mut rig, route, json!(files)).await;
            assert_eq!(coming(&rig), Some((files, false)));
        }
        assert_eq!(rig.mgr.news.borrow().number, 2);
        // The bare pointer comes in.
        enter(&mut rig, 13, Value::Null).await;
        assert_eq!(coming(&rig), None);
    }

    #[tokio::test]
    async fn the_drag_ends_with_whatever_ends_the_visit() {
        for case in [
            "leave",
            "link",
            "off",
            "broken",
            "given back",
            "another",
            "none come",
        ] {
            for is_let_go in [false, true] {
                let mut rig = Rig::new().await;
                enter(&mut rig, 1, json!(3)).await;
                if is_let_go {
                    says(&mut rig, 1, json!(3)).await;
                }
                assert_eq!(coming(&rig), Some((3, is_let_go)), "{case}");
                match case {
                    "leave" => {
                        rig.packet(packet::TYPE_KVM_LEAVE, json!({ "route": 1 }))
                            .await
                    }
                    "link" => rig.mgr.on_link_lost(PEER).await,
                    "off" => rig.mgr.stop_receiving().await,
                    "broken" => {
                        rig.rec.broken.set(true);
                        let to = json!({ "route": 1, "moveSeq": 1, "dx": 1.0, "dy": 0.0 });
                        rig.packet(packet::TYPE_KVM_MOVE, to).await;
                    }
                    "given back" => rig.mgr.give_back("a test", json!({})).await,
                    "another" => {
                        rig.link("other", None).await;
                        let body = json!({ "route": 1, "edge": "left" });
                        let body = body.as_object().cloned().expect("a map");
                        let packet = packet::Packet::new(packet::TYPE_KVM_ENTER, body);
                        rig.mgr.handle_packet("other", packet, Instant::now()).await;
                    }
                    _ => says(&mut rig, 1, json!(0)).await,
                }
                // What was let go can still be on its way, unless the other computer says no.
                let after = (is_let_go && case != "none come").then_some((3, true));
                assert_eq!(coming(&rig), after, "{case}");
            }
        }
    }

    #[tokio::test]
    async fn only_who_brought_the_files_can_say_that_they_were_let_go() {
        let mut rig = Rig::new().await;
        enter(&mut rig, 5, json!(3)).await;
        says(&mut rig, 4, json!(3)).await;
        says(&mut rig, 5, json!("3")).await;
        assert_eq!(coming(&rig), Some((3, false)));
        let now = Instant::now();
        rig.mgr.news.borrow_mut().let_go("other", 0, now);
        assert_eq!(coming(&rig), Some((3, false)));
        // The first time counts, and when it came: the files may be handled before it.
        for later in [0, 5] {
            let body = json!({ "route": 5, "files": 3 });
            let body = body.as_object().cloned().expect("a map");
            let packet = packet::Packet::new(packet::TYPE_KVM_PING, body);
            let at = now - Duration::from_millis(9) + Duration::from_millis(later);
            rig.mgr.handle_packet(PEER, packet, at).await;
        }
        {
            let news = rig.mgr.news.borrow();
            let Some(About::Comes(coming)) = news.drags.back().map(|drag| &drag.about) else {
                panic!("it is gone");
            };
            assert_eq!(coming.let_go, Some(now - Duration::from_millis(9)));
        }
        // The next drag, and then the news that none of its files will come: the first one is still known.
        enter(&mut rig, 6, json!(4)).await;
        says(&mut rig, 6, json!(4)).await;
        assert_eq!(rig.mgr.news.borrow().drags.len(), 2);
        says(&mut rig, 6, json!(0)).await;
        assert_eq!(coming(&rig), Some((3, true)));
    }

    #[test]
    fn only_the_newest_drags_are_known() {
        let mut news = News::default();
        let now = Instant::now();
        for files in 1..=20 {
            news.entered("a", Some(files));
            news.let_go("a", files, now);
        }
        let numbers: Vec<_> = news.drags.iter().map(|drag| drag.number).collect();
        assert_eq!(numbers, (13..=20).collect::<Vec<_>>());
        // Ours: what has begun to go is not what stays here.
        let mut news = News::default();
        news.goes("a", 1, now);
        news.goes("b", 2, now);
        let Some(About::Goes(first)) = news.drags.front_mut().map(|drag| &mut drag.about) else {
            panic!("it is gone");
        };
        first.job = Job::Is(5);
        for device in [Some("a"), Some("b"), None] {
            news.stays(device, "a test");
        }
        let left: Vec<_> = news.drags.iter().map(|drag| drag.number).collect();
        assert_eq!(left, [1, 3, 4, 5]);
    }
}
