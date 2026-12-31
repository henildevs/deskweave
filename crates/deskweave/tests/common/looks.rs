// SPDX-License-Identifier: GPL-3.0-only

//! A device that wants to see the screen here, and a made-up program for the picture.

use std::path::Path;
use std::thread;
use std::time::Duration;

use deskweave::packet::{Packet, TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW};
use serde_json::{Value, json};

use super::peer::RawLinkPeer;
use super::put_program::put_program;
use super::{DaemonGuard, wait_until};

/// It names a key, and has a picture as soon as it knows the other end. With a file `media.screens` beside it, of three screens.
const MEDIA: &str = r#"#!/bin/sh
say() { echo "{\"say\":\"$1\"$2}" >&0; }
say key ',"key":"S0VZ"'
while read -r line; do
  case "$line" in
    *'"do":"peer"'*) say connected; [ -e "$0.screens" ] && say screens ',"of":3'; say drawing ;;
    *'"do":"stop"'*) say ended ',"why":"stopped"'; exit ;;
  esac
done
"#;

/// The variable for a daemon that shall have the program. It lies in `folder`.
pub fn media(folder: &Path) -> (&'static str, String) {
    let program = folder.join("media");
    put_program(&program, MEDIA);
    let program = program.to_str().expect("a path of letters");
    ("DESKWEAVE_MEDIA_PROGRAM", program.to_owned())
}

pub fn look(number: u64, mut body: Value) -> Packet {
    body["number"] = json!(number);
    let body = body.as_object().cloned().expect("a map");
    Packet::new(TYPE_SCREEN_LOOK, body)
}

pub fn asks(peer: &RawLinkPeer, number: u64) {
    peer.send(&look(number, json!({ "do": "ask", "version": 1 })));
}

/// What the device heard about screens, without the numbers.
pub fn heard(peer: &RawLinkPeer) -> Vec<String> {
    let packets = peer.packets.lock().expect("packets");
    let about = packets.iter().filter(|p| p.packet_type == TYPE_SCREEN_SHOW);
    let words = about.map(|p| {
        let why = p.body_str("why").map(|why| format!(" {why}"));
        p.body_str("do").unwrap_or("?").to_owned() + &why.unwrap_or_default()
    });
    words.collect()
}

pub fn hears(peer: &RawLinkPeer, last: &str) {
    wait_until(last, || heard(peer).last().is_some_and(|it| it == last));
}

pub fn screen(daemon: &DaemonGuard, args: Value) -> Result<Value, String> {
    let answer = daemon.ipc_call("screen", args);
    let why = |error: deskweave_core::ipc::ErrorBody| error.why.unwrap_or(error.message);
    answer
        .result
        .ok_or_else(|| answer.error.map(why).expect("an error"))
}

pub fn status(daemon: &DaemonGuard) -> Value {
    screen(daemon, json!({})).expect("the status")
}

pub fn stands_at(daemon: &DaemonGuard, stage: &str) {
    wait_until(stage, || status(daemon)["now"]["stage"] == stage);
}

/// Somebody reads the question of `id`, and gives this answer.
pub fn answers(daemon: &DaemonGuard, id: &str, number: u64, answer: &str) -> Value {
    stands_at(daemon, "question");
    let args = |what: &str| json!({ "do": what, "id": id, "number": number });
    screen(daemon, args("shown")).expect("shown");
    thread::sleep(Duration::from_millis(600));
    screen(daemon, args(answer)).expect("a question")
}

/// Up to the first picture, after an answer or without one.
pub fn is_seen(daemon: &DaemonGuard, peer: &RawLinkPeer, number: u64) {
    hears(peer, "yes");
    let key = json!({ "do": "key", "port": 1740, "key": "QUJD" });
    peer.send(&look(number, key));
    stands_at(daemon, "on");
}
