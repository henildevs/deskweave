// SPDX-License-Identifier: GPL-3.0-only

//! What there is to tell about dragged files that came along with the pointer of another computer. On Linux
//! `dropped.rs` makes a pop-up of it. Only the newest drag is known.

use std::time::Instant;

#[derive(Debug, Default)]
pub struct News {
    /// Goes up with each drag.
    pub number: u64,
    pub coming: Option<Coming>,
    /// The disk is asked for the name of the receive folder: one question at a time.
    pub asks: bool,
}

#[derive(Debug)]
pub struct Coming {
    pub device: String,
    pub files: u64,
    /// When the button was let go: only what the device sends after that is the drop.
    pub let_go: Option<Instant>,
    /// When the pointer left again, if the button was let go before.
    pub left: Option<Instant>,
    /// The name of the receive folder, as soon as the disk has said it.
    pub folder: Option<String>,
    pub transfer: Option<u64>,
}

impl News {
    /// The pointer of `device` came in. `files`: how many it says that it brings.
    pub fn entered(&mut self, device: &str, files: Option<u64>, now: Instant) {
        self.left(now);
        if let Some(files) = files.filter(|n| (1..=super::carry::MAX_FILES as u64).contains(n)) {
            self.number += 1;
            self.coming = Some(Coming {
                device: device.to_owned(),
                files,
                let_go: None,
                left: None,
                folder: None,
                transfer: None,
            });
        }
    }

    /// `device` says what became of its files: they were let go here, or (0) none will come.
    pub fn let_go(&mut self, device: &str, files: u64, now: Instant) {
        match &mut self.coming {
            Some(c) if c.device == device && c.left.is_none() => match files {
                0 => self.coming = None,
                _ => _ = c.let_go.get_or_insert(now),
            },
            _ => {}
        }
    }

    /// Nobody drives this computer any more. What was not let go here goes home with the pointer.
    pub fn left(&mut self, now: Instant) {
        match &mut self.coming {
            Some(c) if c.let_go.is_none() => self.coming = None,
            Some(c) => _ = c.left.get_or_insert(now),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::time::Duration;

    use super::super::tests::{PEER, Rig};
    use super::*;
    use crate::packet;

    /// The files of the drag that is known, whether they were let go here, and whether the pointer has left.
    fn coming(rig: &Rig) -> Option<(u64, bool, bool)> {
        let news = rig.mgr.news.borrow();
        let coming = news.coming.as_ref();
        coming.map(|c| (c.files, c.let_go.is_some(), c.left.is_some()))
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
            assert_eq!(coming(&rig), Some((files, false, false)));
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
                assert_eq!(coming(&rig), Some((3, is_let_go, false)), "{case}");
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
                    "given back" => rig.mgr.give_back("a test", None).await,
                    "another" => {
                        rig.link("other", None).await;
                        let body = json!({ "route": 1, "edge": "left" });
                        let body = body.as_object().cloned().expect("a map");
                        let packet = packet::Packet::new(packet::TYPE_KVM_ENTER, body);
                        rig.mgr.handle_packet("other", packet).await;
                    }
                    _ => says(&mut rig, 1, json!(0)).await,
                }
                // What was let go can still be on its way, unless the other computer says no.
                let after = (is_let_go && case != "none come").then_some((3, true, true));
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
        assert_eq!(coming(&rig), Some((3, false, false)));
        let now = Instant::now();
        rig.mgr.news.borrow_mut().let_go("other", 0, now);
        assert_eq!(coming(&rig), Some((3, false, false)));
        // The first time counts.
        let mut news = rig.mgr.news.borrow_mut();
        news.let_go(PEER, 3, now);
        news.let_go(PEER, 3, now + Duration::from_secs(5));
        assert_eq!(news.coming.as_ref().and_then(|c| c.let_go), Some(now));
    }
}
