// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: shared/test/received.js, received-names.js,
// drop.js, drop-async.js, fastfile.js, fastfile-regressions.js, fx2.js, file-shelf.js,
// asked-send.js, outbox.js

#![cfg(feature = "files")]

mod common;
#[cfg(target_os = "macos")]
mod finder;

use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt, symlink};
#[cfg(windows)]
use std::os::windows::fs::symlink_file as symlink; // for an administrator, as in CI
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use common::peer::*;
use common::{DaemonGuard, DaemonOptions, Gate, free_ports, output, spawn, wait_for, wait_until};
use deskweave::packet::{self, Capabilities, Packet};
use deskweave_core::ipc::ErrorCode;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::sign::CertifiedKey;
use rustls::{ClientConnection, ServerConnection, StreamOwned};
use serde_json::{Map, Value, json};

/// For a test about the limit for silence. All others leave more time: a busy computer can stand still for
/// longer than this, and that is silence, too.
const SHORT_LIMIT: (&str, &str) = ("DESKWEAVE_PAYLOAD_TIMEOUT_MS", "1500");
/// For a test that needs the end of that limit, but is not about it. The computer may stand still for some seconds, and
/// it is still over before a test stops waiting.
const LONGER_LIMIT: (&str, &str) = ("DESKWEAVE_PAYLOAD_TIMEOUT_MS", "5000");

/// More than all buffers of a connection hold.
const LONG: u64 = 64 << 20;

/// A daemon that receives files, with room for two devices.
struct Computer {
    daemon: DaemonGuard,
    /// Held from the start, so that no other program takes one.
    listeners: [TcpListener; 2],
}

impl Computer {
    fn start(env: &[(&'static str, &str)]) -> Self {
        // The computer sends on the first ones.
        let ports = free_ports(6);
        let listeners = [4, 5].map(|n| {
            // A program that another test starts can still have the port for a moment.
            let mut listener = None;
            wait_until("a port", || {
                listener = TcpListener::bind((Ipv4Addr::LOCALHOST, ports + n)).ok();
                listener.is_some()
            });
            let listener = listener.expect("a listener");
            listener.set_nonblocking(true).expect("nonblocking");
            listener
        });
        let daemon = DaemonGuard::start(DaemonOptions {
            allow: &["files-receive"],
            env: env.iter().map(|(k, v)| (*k, (*v).to_owned())).collect(),
            ..options(ports, 6)
        });
        Self { daemon, listeners }
    }

    /// One that sends files, too.
    fn sending(env: &[(&'static str, &str)]) -> Self {
        let mut computer = Self::start(env);
        computer.daemon.allow = &["files"];
        computer
    }

    /// The path of a new file, which is not in Downloads.
    fn file(&self, name: &str, content: &[u8]) -> String {
        let path = self.daemon.tmp.path().join(name);
        fs::write(&path, content).expect("write");
        path.to_string_lossy().into_owned()
    }

    /// A file of `LONG` bytes, all of them zeros.
    fn long_file(&self) -> String {
        let path = self.file("long", b"");
        let file = fs::File::create(&path).expect("create");
        file.set_len(LONG).expect("set length");
        path
    }

    fn send(&self, device: &str, paths: &[impl AsRef<str>]) -> u64 {
        let paths: Vec<_> = paths.iter().map(AsRef::as_ref).collect();
        let args = json!({ "id": device, "paths": paths });
        let answer = self.daemon.ipc_call("send", args);
        let error = answer.error;
        let result = answer.result.unwrap_or_else(|| panic!("{error:?}"));
        result["transfer"].as_u64().expect("a transfer")
    }

    fn refuses_to_send(&self, args: Value) -> String {
        let error = self.daemon.ipc_call("send", args).error;
        let error = error.expect("an error");
        if error.code != ErrorCode::NotConnected {
            assert_eq!(error.why.as_deref(), why(&error.message));
        }
        error.message
    }

    fn cli_fails(&self, args: &[&str]) -> String {
        let out = self.daemon.run_cli(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    fn transfer(&self, id: u64) -> Value {
        let transfers = self.transfers().into_iter();
        let found = transfers.into_iter().find(|t| t["id"] == id);
        found.unwrap_or_default()
    }

    /// Waits for the end of this transfer, and returns its error.
    fn wait_for_failure(&self, id: u64) -> String {
        wait_until("the transfer fails", || {
            self.transfer(id)["state"] == "failed"
        });
        let transfer = self.transfer(id);
        let error = transfer["error"].as_str().expect("an error");
        assert_eq!(transfer["why"], json!(why(error)), "{error}");
        error.to_owned()
    }

    fn wait_for_the_end(&self, id: u64) {
        wait_until("the end", || self.transfer(id)["state"] == "done");
    }

    /// `id`: a number, also as JSON.
    fn cancel(&self, id: impl std::fmt::Display) {
        self.cli(&["files", "cancel", &id.to_string()]);
    }

    fn cli(&self, args: &[&str]) -> String {
        let out = self.daemon.run_cli(args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {stderr}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Another Deskweave.
    fn device(&self, n: u16) -> Device<'_> {
        let mut lists = common::capabilities();
        lists.incoming.retain(|t| *t != packet::TYPE_REST);
        lists.outgoing.retain(|t| *t != packet::TYPE_REST);
        self.device_that_lists(n, lists)
    }

    /// One that does not know folders, and gives no answer for a file.
    fn phone(&self, n: u16) -> Device<'_> {
        let mut lists = common::capabilities();
        let own = [packet::TYPE_FOLDER, packet::TYPE_SAVED, packet::TYPE_REST];
        lists.incoming.retain(|t| !own.contains(t));
        lists.outgoing.retain(|t| !own.contains(t));
        self.device_that_lists(n, lists)
    }

    /// One that may ask for the rest of a job, and lets us ask.
    fn one_that_asks(&self, n: u16) -> Device<'_> {
        self.device_that_lists(n, common::capabilities())
    }

    fn device_that_lists(&self, n: u16, lists: Capabilities) -> Device<'_> {
        let id = format!("{n}").repeat(32);
        let listener = self.listeners[usize::from(n)].try_clone().expect("clone");
        // Windows does not copy this.
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("address").port();
        Device {
            computer: self,
            peer: RawLinkPeer::connect_and_pair_as(&self.daemon, &id, "Phone", lists),
            listener,
            port,
        }
    }

    fn files(&self, args: Value) -> Value {
        let answer = self.daemon.ipc_call("files", args);
        answer
            .result
            .unwrap_or_else(|| panic!("{:?}", answer.error))
    }

    /// The newest first.
    fn transfers(&self) -> Vec<Value> {
        let status = self.files(json!({}));
        status["transfers"].as_array().expect("transfers").clone()
    }

    fn wait_for(&self, state: &str) -> Value {
        let mut newest = Value::Null;
        wait_until(&format!("the newest transfer is {state}"), || {
            newest = self.transfers().into_iter().next().unwrap_or_default();
            newest["state"] == state
        });
        let error = newest["error"].as_str().unwrap_or("");
        assert_eq!(newest["why"], json!(why(error)), "{error}");
        newest
    }

    fn downloads(&self) -> PathBuf {
        self.daemon.tmp.path().join("Downloads")
    }

    /// Every name in Downloads, the hidden ones too.
    fn names(&self) -> Vec<String> {
        names_in(&self.downloads())
    }

    fn has(&self, name: &str) -> bool {
        self.names().iter().any(|n| n == name)
    }

    /// A partial file is deleted soon after its transfer has ended.
    fn wait_until_empty(&self) {
        wait_until("Downloads is empty", || self.names().is_empty());
    }

    fn content(&self, name: &str) -> Vec<u8> {
        fs::read(self.downloads().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    }
}

/// `-STOP`: it stands still, and this waits until it does. `-CONT`: it goes on.
#[cfg(unix)]
fn signal(daemon: &DaemonGuard, name: &str) {
    let pid = daemon.pid().expect("pid").to_string();
    let sent = output(Command::new("kill").args([name, &pid]));
    assert!(sent.status.success(), "{sent:?}");
    if name == "-STOP" {
        wait_until("it stands still", || {
            let state = output(Command::new("ps").args(["-o", "state=", "-p", &pid]));
            state.stdout.trim_ascii_start().starts_with(b"T")
        });
    }
}

/// The word for a window that belongs to a text for people.
fn why(error: &str) -> Option<&'static str> {
    let words = [
        ("may block deskweaved", "no_answer"),
        ("does not answer", "timeout"),
        (NOT_SAID, "unanswered"),
        ("). Look there for the reason.", "broken_off"),
        ("took too long to read this here", "timeout"),
        ("device is not connected", "broken_off"),
        ("device not found", "broken_off"),
        ("incomplete after", "broken_off"),
        ("no longer allowed", "broken_off"),
        ("does not match link certificate", "broken_off"),
        ("did not take the", "not_taken"),
        ("payload I/O error", "broken_off"),
        ("too many files open", "too_much_open"),
        ("became shorter", "cannot_read"),
        ("is not a file", "cannot_read"),
        (NO_FILE, "cannot_read"),
        ("more than 10000 files", "too_many"),
        ("wait already", "too_many"),
        ("is a folder", "is_folder"),
        ("cannot take folders", "is_folder"),
        ("the folder is too big", "folder_too_big"),
        ("what came is not a folder", "broken_off"),
        ("Permission denied", "cannot_read"),
        ("left out", "left_out"),
        ("other files did not come", "incomplete"),
        ("not enough free disk space", "disk_full"),
        ("does not take files", "peer_refused"),
        ("has changed since", "changed"),
        ("the rest was stopped there", "stopped_there"),
        ("breaks off again and again", "breaks_off"),
        ("did not come back", "stayed_away"),
    ];
    let known = words.iter().find(|(text, _)| error.contains(text));
    known.map(|(_, why)| *why)
}

/// Nobody knows then whether the last file is there.
const NOT_SAID: &str = "the device did not say whether it has saved it";

/// What the system says about a file that is not there.
const NO_FILE: &str = match cfg!(windows) {
    true => "The system cannot find the file specified",
    false => "No such file",
};

/// Of the last change, in ms.
fn modified(path: impl AsRef<Path>) -> u128 {
    let time = fs::metadata(path).and_then(|meta| meta.modified());
    let since = time.expect("a time").duration_since(SystemTime::UNIX_EPOCH);
    since.expect("after 1970").as_millis()
}

fn options(ports: u16, count: u16) -> DaemonOptions {
    DaemonOptions {
        payload_port_min: Some(ports),
        payload_port_max: Some(ports + count - 1),
        payload_timeout_ms: Some(20_000),
        log_filter: Some("trace".to_owned()),
        ..Default::default()
    }
}

fn names_in(dir: &Path) -> Vec<String> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut names: Vec<_> = entries
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

struct Device<'a> {
    computer: &'a Computer,
    peer: RawLinkPeer,
    listener: TcpListener,
    port: u16,
}

impl Device<'_> {
    fn choose(&mut self, verb: &str, words: &[&str]) {
        self.peer.choose(&self.computer.daemon, verb, words);
    }

    fn share(&self, body: Value) {
        self.send(packet::TYPE_SHARE, body, None);
    }

    fn send(&self, packet_type: &str, body: Value, size: Option<i64>) {
        let mut packet = Packet::ping(None);
        packet.packet_type = packet_type.to_owned();
        packet.body = body.as_object().cloned().expect("a body");
        if let Some(size) = size {
            packet.payload_size = Some(size);
            let info = Map::from_iter([("port".to_owned(), json!(self.port))]);
            packet.payload_transfer_info = Some(info);
        }
        self.peer.send(&packet);
    }

    fn announce(&self, name: &str, size: i64) {
        self.announce_of(1, name, size);
    }

    /// One of `files` files that are sent together.
    fn announce_of(&self, files: i64, name: &str, size: i64) {
        let body = json!({ "filename": name, "numberOfFiles": files });
        self.send(packet::TYPE_SHARE, body, (size != 0).then_some(size));
    }

    /// A folder. `body` can change what is said about it.
    fn announce_folder(&self, name: &str, body: Value, size: i64) {
        let mut all = json!({ "name": name, "entries": 0, "bytes": 0, "numberOfFiles": 1 });
        let all_fields = all.as_object_mut().expect("an object");
        all_fields.extend(body.as_object().cloned().expect("a body"));
        self.send(packet::TYPE_FOLDER, all, Some(size));
    }

    fn accept_tcp(&self) -> TcpStream {
        let mut call = None;
        wait_until("the computer connects", || {
            call = self.listener.accept().ok();
            call.is_some()
        });
        let stream = call.expect("a connection").0;
        stream.set_nonblocking(false).expect("blocking");
        let limit = Some(Duration::from_secs(8));
        stream.set_read_timeout(limit).expect("read timeout");
        stream
    }

    fn accept(&self) -> Tls {
        self.answer(self.accept_tcp())
    }

    /// To a call that came before.
    fn answer(&self, call: TcpStream) -> Tls {
        let key = self.peer.key_der.clone_key();
        answer_as(call, self.peer.cert_der.clone(), key)
    }

    fn accept_as(&self, cert: CertificateDer<'static>, key: PrivateKeyDer<'static>) -> Tls {
        answer_as(self.accept_tcp(), cert, key)
    }

    /// Returns when the computer has read everything that was sent before. Once in a test: it waits
    /// for this very text, because an earlier one can be the newest for a moment.
    fn sync(&self) {
        self.share(json!({ "text": "sync" }));
        wait_until("the text", || {
            let newest = self.computer.daemon.ipc_call("files-text", json!({}));
            newest.result.is_some_and(|r| r["text"] == "sync")
        });
    }

    /// The link ends, as after sleep.
    fn hang_up(&mut self) {
        self.peer.hang_up();
        let daemon = &self.computer.daemon;
        daemon.wait_for_the_end_of_the_link(&self.peer.id);
    }

    /// Of three files. `again`: it was announced on an older link, too.
    fn offer(&self, id: i64, name: &str, size: i64, again: bool) {
        self.offer_as(
            id,
            size,
            json!({ "filename": name, "numberOfFiles": 3, "again": again }),
        );
    }

    /// The file at this place of a job, with so many that are still to come.
    fn offer_place(&self, (job, place): (i64, i64), files: u64, name: &str) {
        let mut body = one_of(files, name);
        (body["job"], body["place"]) = (json!(job), json!(place));
        self.send(packet::TYPE_SHARE, body, Some(1));
    }

    /// Whether it may still come. The answer is that of the computer.
    fn asks(&self, (job, place): (i64, i64), files: u64, name: &str) -> Tls {
        let mut body = one_of(files, name);
        (body["job"], body["place"], body["rest"]) = (json!(job), json!(place), json!(true));
        self.send(packet::TYPE_SHARE, body, Some(1));
        self.accept()
    }

    fn offer_as(&self, id: i64, size: i64, body: Value) {
        let mut packet = Packet::new(packet::TYPE_SHARE, body.as_object().cloned().expect("map"));
        packet.id = id;
        // -1: not known.
        if size != 0 {
            packet.with_payload_info(u64::try_from(size).ok(), self.port);
        }
        self.peer.send(&packet);
    }

    fn is_not_called(&self) -> bool {
        thread::sleep(Duration::from_millis(300));
        matches!(self.listener.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock)
    }

    /// The computer calls and says nothing: it does not want the file.
    fn is_refused(&self) -> bool {
        let call = std::io::copy(&mut self.accept_tcp(), &mut std::io::sink());
        call.is_ok_and(|bytes| bytes == 0)
    }

    fn send_file(&self, name: &str, content: &[u8]) {
        self.announce(name, content.len() as i64);
        finish(self.accept(), content);
    }

    /// The packets for files, folders and links that came.
    fn shares(&self) -> Vec<Packet> {
        let packets = self.peer.packets.lock().expect("lock");
        let shares = packets
            .iter()
            .filter(|p| [packet::TYPE_SHARE, packet::TYPE_FOLDER].contains(&&*p.packet_type));
        shares.cloned().collect()
    }

    /// Whether the rest may come, after this many questions.
    fn question(&self, before: usize) -> Packet {
        let asks = |p: &Packet| p.body_bool("rest") == Some(true);
        let questions = || self.shares().into_iter().filter(asks);
        wait_until("a question", || questions().count() > before);
        questions().nth(before).expect("it")
    }

    /// Answers a question with this byte.
    fn says(&self, question: &Packet, answer: u8) -> Incoming {
        let mut stream = self.fetch(question);
        stream.0.write_all(&[answer]).expect("answer");
        stream.0.flush().expect("answer");
        stream
    }

    /// Lets the first of these files arrive, and a part of the second one.
    fn takes_more_than_one(&self, files: &[String]) -> (u64, Incoming) {
        let id = self.computer.send(&self.peer.id, files);
        assert!(self.fetch(&self.share_number(0)).rest().1);
        wait_until("the second", || self.shares().len() > 1);
        let mut second = self.fetch(&self.shares()[1]);
        second.read(1);
        (id, second)
    }

    /// The question comes at once, as the device is still there.
    fn breaks_off_after_one(&self, files: &[String]) -> u64 {
        self.takes_more_than_one(files).0
    }

    /// The link ends first. Otherwise the question may go out on it and be lost, and the next one comes only when the
    /// time to connect is over.
    fn goes_after_one(&mut self, files: &[String]) -> u64 {
        let (id, second) = self.takes_more_than_one(files);
        self.hang_up();
        drop(second);
        id
    }

    /// The packet with this number, from 0. No other may be there yet.
    fn share_number(&self, n: usize) -> Packet {
        wait_until("a packet", || self.shares().len() > n);
        let shares = self.shares();
        assert_eq!(shares.len(), n + 1);
        shares[n].clone()
    }

    fn fetch_as(&self, share: &Packet, ck: Arc<CertifiedKey>) -> Incoming {
        let port = share.payload_port().expect("a port");
        let sock = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("connect");
        let limit = Some(Duration::from_secs(8));
        sock.set_read_timeout(limit).expect("read timeout");
        let name = "deskweave".try_into().expect("a name");
        let tls = ClientConnection::new(raw_client_cfg(ck), name).expect("tls");
        Incoming(StreamOwned::new(tls, sock))
    }

    fn fetch(&self, share: &Packet) -> Incoming {
        let key = self.peer.key_der.clone_key();
        self.fetch_as(share, matching_ck(self.peer.cert_der.clone(), key))
    }
}

/// A file that the computer sends.
struct Incoming(StreamOwned<ClientConnection, TcpStream>);

impl Incoming {
    fn read(&mut self, len: usize) {
        self.0.read_exact(&mut vec![0; len]).expect("read");
    }

    /// The rest, and whether the stream ends properly after it.
    fn rest(&mut self) -> (Vec<u8>, bool) {
        let mut content = Vec::new();
        let ended = self.0.read_to_end(&mut content).is_ok();
        if ended {
            // "The folder is saved." For a file it means nothing.
            self.0.conn.send_close_notify();
            let _ = self.0.flush();
        }
        (content, ended)
    }

    /// In how many pieces the content comes, until its end. One record of TLS after the other: on a busy
    /// computer more than one can be here already.
    fn pieces(&mut self) -> usize {
        let (conn, sock) = (&mut self.0.conn, &mut self.0.sock);
        let mut pieces = 0;
        loop {
            while conn.wants_write() {
                conn.write_tls(sock).expect("write");
            }
            let mut record = vec![0; 5];
            sock.read_exact(&mut record).expect("a record");
            let len = u16::from_be_bytes([record[3], record[4]]);
            record.resize(5 + usize::from(len), 0);
            sock.read_exact(&mut record[5..]).expect("all of it");
            conn.read_tls(&mut &record[..]).expect("read");
            let state = conn.process_new_packets().expect("a good record");
            let mut content = vec![0; state.plaintext_bytes_to_read()];
            conn.reader().read_exact(&mut content).expect("content");
            pieces += usize::from(!content.is_empty());
            if state.peer_has_closed() {
                return pieces;
            }
        }
    }

    fn is_broken_off(&mut self) -> bool {
        let (content, ended) = self.rest();
        !ended && (content.len() as u64) < LONG
    }
}

/// What is said of one of `files` files, of one byte each, that are sent together.
fn one_of(files: u64, name: &str) -> Value {
    json!({ "filename": name, "numberOfFiles": files, "totalPayloadSize": files })
}

/// Sends the content and ends the stream properly.
fn finish(mut stream: Tls, content: &[u8]) {
    stream.write_all(content).expect("send content");
    stream.conn.send_close_notify();
    stream.flush().expect("send the end");
}

/// Waits until the other side has closed the connection.
fn is_closed(stream: &mut TcpStream) -> bool {
    match std::io::copy(stream, &mut std::io::sink()) {
        Ok(_) => true,
        Err(e) => [ErrorKind::ConnectionReset, ErrorKind::ConnectionAborted].contains(&e.kind()),
    }
}

/// The records of a folder, as `docs/protocol.md` has them.
fn file(name: &str, content: &[u8], ms: i64) -> Vec<u8> {
    let mut record = folder(name);
    record[0] = b'F';
    record.extend((content.len() as u64).to_le_bytes());
    record.extend(ms.to_le_bytes());
    record.extend(content);
    record
}

fn folder(name: &str) -> Vec<u8> {
    let mut record = b"D".to_vec();
    record.extend((name.len() as u16).to_le_bytes());
    record.extend(name.as_bytes());
    record
}

fn some_bytes(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 + i / 251) as u8).collect()
}

#[test]
fn a_file_arrives_with_its_time_and_without_execute_bits() {
    let computer = Computer::start(&[]);
    let phone = computer.device(0);
    let content = some_bytes(700_000);
    let body = json!({ "filename": "run.sh", "lastModified": 1_600_000_000_000_i64, "open": true });
    phone.send(packet::TYPE_SHARE, body, Some(content.len() as i64));
    finish(phone.accept(), &content);

    let done = computer.wait_for("done");
    assert_eq!(computer.names(), ["run.sh"]);
    assert!(computer.content("run.sh") == content);
    let path = computer.downloads().join("run.sh");
    assert_eq!(modified(&path), 1_600_000_000_000);
    #[cfg(unix)]
    {
        let meta = fs::metadata(&path).expect("metadata");
        assert_eq!(meta.permissions().mode() & 0o111, 0);
    }
    #[cfg(windows)]
    {
        let mark = format!("{}:Zone.Identifier", path.display());
        let mark = fs::read_to_string(mark).expect("the mark");
        assert_eq!(mark, "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    assert_eq!(done["kind"], "file");
    assert_eq!(done["filesDone"], 1);
    assert_eq!(done["bytesDone"], content.len());
    assert_eq!(done["received"][0]["path"], json!(path));
    assert_eq!(done["received"][0]["sizeUnknown"], false);
    assert_eq!(done["received"][0]["isFolder"], false);
    let shown = computer.cli(&["files"]);
    assert!(shown.contains("1 of 1 files"), "{shown}");
    assert!(!shown.contains("folder)"), "{shown}");
    #[cfg(target_os = "macos")]
    {
        let out = output(
            std::process::Command::new("xattr")
                .args(["-p", "com.apple.quarantine"])
                .arg(&path),
        );
        let mark = String::from_utf8_lossy(&out.stdout);
        assert!(
            mark.starts_with("0081;") && mark.contains(";Weave;"),
            "{mark}"
        );
    }
}

/// KDE Connect on a computer announces the next file while one is still on its way, on one port.
#[test]
fn files_of_a_batch_arrive_one_after_the_other() {
    let computer = Computer::start(&[]);
    let phone = computer.device(0);
    let (a, c) = (some_bytes(300_000), some_bytes(10));
    phone.announce_of(3, "a", a.len() as i64);
    let mut first = phone.accept();
    first.write_all(&a[..1000]).expect("send");
    phone.announce_of(3, "empty", 0);
    phone.announce_of(3, "c", c.len() as i64);
    let running = computer.wait_for("running");
    assert_eq!(
        (&running["name"], &running["files"]),
        (&json!("a"), &json!(3))
    );
    finish(first, &a[1000..]);
    finish(phone.accept(), &c);
    let done = computer.wait_for("done");
    assert_eq!(done["filesDone"], 3);
    assert_eq!(computer.transfers().len(), 1);
    assert_eq!(computer.names(), ["a", "c", "empty"]);
    assert!(computer.content("a") == a && computer.content("c") == c);
    assert!(computer.content("empty").is_empty());
}

#[test]
fn many_small_files_arrive_and_the_list_stays_short() {
    let computer = Computer::start(&[]);
    let phone = computer.device(0);
    for i in 0..300 {
        phone.announce_of(300, &format!("{i}.txt"), 5);
        finish(phone.accept(), format!("{i:05}").as_bytes());
    }
    let done = computer.wait_for("done");
    assert_eq!(computer.names().len(), 300);
    assert_eq!(computer.content("217.txt"), b"00217");
    assert_eq!(done["received"].as_array().map(Vec::len), Some(20));
    for i in 0..25 {
        phone.announce(&format!("single {i}"), 0);
    }
    wait_until("the last file", || computer.names().len() == 325);
    wait_until("20 entries", || computer.transfers().len() == 20);
}

#[test]
fn only_complete_files_are_kept() {
    let computer = Computer::start(&[LONGER_LIMIT]);
    let phone = computer.phone(0);
    let content = some_bytes(5000);

    phone.announce("short", 5001);
    finish(phone.accept(), &content);
    let failed = computer.wait_for("failed");
    assert!(
        failed["error"]
            .as_str()
            .is_some_and(|e| e.contains("incomplete"))
    );
    computer.wait_until_empty();

    // The size is unknown: only a proper end says that the file is complete.
    phone.announce("cut", -1);
    let mut stream = phone.accept();
    stream.write_all(&content).expect("send");
    drop(stream);
    wait_until("two failed", || computer.transfers().len() == 2);
    computer.wait_for("failed");
    computer.wait_until_empty();

    phone.announce("unknown", -1);
    finish(phone.accept(), &content);
    assert_eq!(
        computer.wait_for("done")["received"][0]["sizeUnknown"],
        true
    );

    // More than announced is kept: a phone announces what its media library says.
    phone.announce("long", 4000);
    finish(phone.accept(), &content);
    wait_until("the long file", || computer.names() == ["long", "unknown"]);
    assert!(computer.content("long") == content && computer.content("unknown") == content);

    // All bytes came, then silence.
    phone.announce("silent", 5000);
    let mut stream = phone.accept();
    stream.write_all(&content).expect("send");
    stream.flush().expect("send");
    wait_until("the silent file", || {
        computer.names() == ["long", "silent", "unknown"]
    });
    assert!(computer.content("silent") == content);
}

#[test]
fn a_transfer_that_is_stopped_leaves_nothing() {
    stopped_transfers_leave_nothing(false);
}

#[test]
fn a_folder_that_is_stopped_leaves_nothing() {
    stopped_transfers_leave_nothing(true);
}

fn stopped_transfers_leave_nothing(is_folder: bool) {
    let computer = Computer::start(&[]);
    let mut phone = computer.device(0);
    let start = |phone: &Device, name: &str| {
        let mut content = some_bytes(400_000);
        if is_folder {
            phone.announce_folder(name, json!({ "numberOfFiles": 3 }), -1);
            let half = file("half", &some_bytes(1_000_000), 0);
            content = [folder("sub"), file("whole", b"1", 0), half].concat();
            content.truncate(400_000);
        } else {
            phone.announce_of(3, name, 1_000_000);
        }
        phone.announce_of(3, "next", 10);
        let mut stream = phone.accept();
        stream.write_all(&content).expect("send");
        wait_until("a partial file", || {
            computer.names().iter().any(|n| n.ends_with(".part"))
        });
        // The second one connects before its turn.
        (stream.sock, phone.accept_tcp())
    };

    let (mut stream, _next) = start(&phone, "cancelled");
    let id = computer.wait_for("running")["id"].clone();
    computer.cancel(id);
    assert!(is_closed(&mut stream));
    computer.wait_for("cancelled");
    computer.wait_until_empty();
    phone.send_file("after", b"works again");
    computer.wait_for("done");
    fs::remove_file(computer.downloads().join("after")).expect("remove");

    let (mut stream, _next) = start(&phone, "off");
    computer
        .daemon
        .choose("deny", &phone.peer.id, &["files-receive"]);
    // When this is answered, all is gone already.
    assert!(computer.names().is_empty() && computer.transfers().is_empty());
    assert!(is_closed(&mut stream));
    phone.peer.connect_again(&computer.daemon);
    phone.announce("while off", 10);
    assert!(phone.is_not_called());
    phone.choose("allow", &["files-receive"]);

    // While another device may still send files, it is a failure like others.
    let _other = computer.device(1);
    let (mut stream, _next) = start(&phone, "denied");
    phone.choose("deny", &["files-receive"]);
    assert!(is_closed(&mut stream));
    let failed = computer.wait_for("failed");
    let error = failed["error"].as_str().expect("an error");
    assert!(error.contains("no longer allowed"), "{error}");
    computer.wait_until_empty();
    phone.choose("allow", &["files-receive"]);

    let (mut stream, _next) = start(&phone, "unpaired");
    computer.cli(&["unpair", &phone.peer.id]);
    assert!(is_closed(&mut stream));
    computer.wait_until_empty();
    computer.wait_for("failed");
    phone.announce("while unpaired", 10);
    assert!(phone.is_not_called());
}

#[test]
fn stopping_the_program_leaves_no_partial_file() {
    let mut computer = Computer::start(&[]);
    let phone = computer.device(0);
    phone.announce("half", 1_000_000);
    let mut stream = phone.accept();
    stream.write_all(&some_bytes(400_000)).expect("send");
    wait_until("a partial file", || computer.names().len() == 1);
    drop(phone);
    assert!(computer.daemon.stop().success());
    assert!(computer.names().is_empty());
}

#[test]
fn a_lost_link_does_not_stop_the_file_that_moves() {
    let computer = Computer::start(&[]);
    let phone = computer.device(0);
    let content = some_bytes(500_000);
    phone.announce_of(2, "moves", content.len() as i64);
    phone.announce_of(2, "waits", 10);
    let mut stream = phone.accept();
    stream.write_all(&content[..1000]).expect("send");
    let Device { peer, listener, .. } = phone;
    let id = peer.id.clone();
    drop(peer);
    computer.daemon.wait_for_the_end_of_the_link(&id);
    finish(stream, &content[1000..]);
    let failed = computer.wait_for("failed");
    assert_eq!(failed["filesDone"], 1);
    wait_until("only what is complete", || computer.names() == ["moves"]);
    assert!(computer.content("moves") == content);
    drop(listener);
}

#[test]
fn a_long_transfer_stays_in_the_list_when_it_ends() {
    let computer = Computer::start(&[]);
    let phone = computer.device(0);
    phone.announce("long", 4);
    let stream = phone.accept();
    for i in 0..25 {
        phone.send(packet::TYPE_SHARE, json!({ "text": format!("{i}") }), None);
    }
    phone.sync();
    finish(stream, b"long");
    wait_until("the long one, last", || {
        let transfers = computer.transfers();
        transfers.len() == 20 && transfers[0]["filesDone"] == 1
    });
}

#[test]
fn a_batch_ends_when_its_files_do_not_come() {
    let computer = Computer::start(&[("DESKWEAVE_FILES_BATCH_GAP_MS", "300")]);
    let phone = computer.device(0);
    phone.announce_of(5, "1", 0);
    phone.announce_of(5, "2", 0);
    wait_until("two files", || computer.names().len() == 2);
    let part = computer.wait_for("failed");
    assert_eq!((&part["files"], &part["filesDone"]), (&json!(5), &json!(2)));
    assert_eq!(part["why"], "incomplete");
    phone.announce_of(1, "3", 0);
    wait_until("a new transfer", || computer.transfers().len() == 2);

    // `update` says how many there really are.
    phone.announce_of(9, "4", 0);
    wait_until("file 4", || computer.names().len() == 4);
    let body = json!({ "numberOfFiles": 1, "totalPayloadSize": 0 });
    phone.send(packet::TYPE_SHARE_UPDATE, body, None);
    computer.wait_for("done");
}

/// Two of five files are here. Then nothing more comes, or its link ends, or it is gone in the middle of the third.
#[test]
fn a_sender_that_stops_has_not_sent_everything() {
    for case in ["stopped", "no network", "killed"] {
        let computer = Computer::start(&[("DESKWEAVE_FILES_BATCH_GAP_MS", "500")]);
        let mut sender = computer.device(0);
        sender.announce_of(5, "1", 0);
        sender.announce_of(5, "2", 1);
        finish(sender.accept(), b"2");
        wait_until("two files", || computer.names() == ["1", "2"]);
        match case {
            "stopped" => {}
            "no network" => sender.hang_up(),
            _ => {
                sender.announce_of(5, "3", 1000);
                let mut stream = sender.accept();
                stream.write_all(b"3").expect("send");
                drop((sender, stream));
            }
        }
        let part = computer.wait_for("failed");
        let why = if case == "killed" {
            "broken_off"
        } else {
            "incomplete"
        };
        assert_eq!(part["why"], why, "{case}");
        let counts = (&part["filesDone"], &part["files"]);
        assert_eq!(counts, (&json!(2), &json!(5)), "{case}");
        // What came of the third is deleted a moment after it is said.
        wait_until(case, || computer.names() == ["1", "2"]);
    }
    // One that never says how many there are: each is all that is known.
    let computer = Computer::start(&[]);
    let phone = computer.device(0);
    for name in ["1", "2"] {
        phone.share(json!({ "filename": name }));
        wait_until("it is here", || computer.names().contains(&name.to_owned()));
        let done = computer.wait_for("done");
        assert_eq!((&done["filesDone"], &done["files"]), (&json!(1), &json!(1)));
    }
}

/// The other side of the same: who sends says how many went, and not that all did.
#[test]
fn a_receiver_that_goes_has_not_got_everything() {
    for case in ["no network", "killed"] {
        let computer = Computer::sending(&[LONGER_LIMIT]);
        let mut receiver = computer.device(0);
        // The second one is larger than what the system keeps on its way: that counts as sent (plan 21).
        let long = computer.long_file();
        let files = [computer.file("1", b"1"), long, computer.file("3", b"3")];
        let id = computer.send(&receiver.peer.id, &files);
        assert!(receiver.fetch(&receiver.share_number(0)).rest().1);
        let second = receiver.share_number(1);
        if case == "killed" {
            let mut stream = receiver.fetch(&second);
            stream.0.read_exact(&mut [0; 1000]).expect("a part");
            drop((receiver, stream));
        } else {
            receiver.hang_up();
        }
        wait_until("it fails", || computer.transfer(id)["state"] == "failed");
        let part = computer.transfer(id);
        let counts = (&part["filesDone"], &part["files"]);
        assert_eq!(counts, (&json!(1), &json!(3)), "{case}: {part}");
    }
}

/// The second of four breaks off, and its sender goes on with the third. None of them is missing twice.
#[test]
fn who_goes_on_after_a_failure_has_no_others_missing() {
    let computer = Computer::start(&[("DESKWEAVE_FILES_BATCH_GAP_MS", "500")]);
    let phone = computer.device(0);
    phone.offer_as(1, 1, one_of(4, "a"));
    finish(phone.accept(), b"1");
    phone.offer_as(2, 1, one_of(4, "b"));
    drop(phone.accept());
    computer.wait_for("failed");
    for (id, name) in [(3, "c"), (4, "d")] {
        phone.offer_as(id, 1, one_of(4, name));
        finish(phone.accept(), b"1");
    }
    let rest = computer.wait_for("done");
    assert_eq!((&rest["filesDone"], &rest["files"]), (&json!(2), &json!(2)));
    let first = &computer.transfers()[1];
    assert_eq!(
        (&first["filesDone"], &first["files"]),
        (&json!(1), &json!(4))
    );
    assert_eq!(
        first["at"], rest["at"],
        "that tells the app that both are one"
    );
    wait_until("only what is complete", || {
        computer.names() == ["a", "c", "d"]
    });
}

/// One of six fails, two later ones do not get through any more, and then all are sent once more. All are here then.
#[test]
fn the_same_files_once_more_after_a_failure_are_a_new_job() {
    let computer = Computer::start(&[("DESKWEAVE_FILES_BATCH_GAP_MS", "500")]);
    let phone = computer.device(0);
    let mut id = 0;
    let mut send = |name: &str, is_whole: bool| {
        id += 1;
        phone.offer_as(id, 1, one_of(6, name));
        let stream = phone.accept();
        match is_whole {
            true => finish(stream, b"1"),
            false => drop(stream),
        }
    };
    let failed = || {
        let all = computer.transfers();
        all.iter().filter(|t| t["state"] == "failed").count()
    };
    send("a", true);
    send("b", false);
    wait_until("the second fails", || failed() == 1);
    send("c", true);
    send("d", false);
    wait_until("the fourth fails", || failed() == 2);
    for name in ["a", "b", "c", "d", "e", "f"] {
        send(name, true);
    }
    let all = computer.wait_for("done");
    assert_eq!((&all["filesDone"], &all["files"]), (&json!(6), &json!(6)));
    assert_eq!(failed(), 2);
    assert_ne!(all["at"], computer.transfers()[1]["at"]);
}

/// After a file that failed, those that wait go on in a batch of their own.
#[test]
fn files_behind_a_failed_one_still_arrive() {
    let computer = Computer::start(&[]);
    let phone = computer.device(0);
    phone.announce_of(3, "broken", 100);
    let broken = phone.accept();
    phone.announce_of(3, "b", 1);
    phone.announce_of(3, "c", 1);
    phone.sync();
    finish(broken, b"too short");
    finish(phone.accept(), b"b");
    finish(phone.accept(), b"c");
    let done = computer.wait_for("done");
    assert_eq!((&done["files"], &done["filesDone"]), (&json!(2), &json!(2)));
    let transfers = computer.transfers();
    let states: Vec<_> = transfers.iter().map(|t| t["state"].as_str()).collect();
    assert_eq!(states, ["done", "failed", "done"].map(Some)); // the text ended first
    assert_eq!(
        done["at"], transfers[1]["at"],
        "that tells the app that both are one"
    );
    wait_until("only what is complete", || computer.names() == ["b", "c"]);
}

#[test]
fn links_and_texts_are_listed_and_never_opened() {
    let opened = tempfile::tempdir().expect("tempdir");
    let log = opened.path().join("opened");
    for name in ["xdg-open", "open", "gio"] {
        let path = opened.path().join(name);
        let script = format!("#!/bin/sh\necho \"$0 $*\" >> {}\n", log.display());
        fs::write(&path, script).expect("write script");
        #[cfg(unix)]
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let path = std::env::var("PATH").unwrap_or_default();
    let path = format!("{}:{path}", opened.path().display());
    let mut computer = Computer::start(&[("PATH", &path)]);
    let phone = computer.device(0);
    phone.share(json!({ "url": "https://example.org/secret-page" }));
    phone.share(json!({ "text": "old text" }));
    phone.share(json!({ "text": "secret \u{1b}[31m text", "url": "https://example.org/ignored" }));
    for url in [
        "file:///etc/passwd",
        "https://example.org/\u{202e}gro.live",
        "javascript:alert(1)",
        "https://example.org/\u{1b}[31m",
        "ftp://example.org/",
        &format!("https://example.org/{}", "x".repeat(9000)),
    ] {
        phone.share(json!({ "url": url }));
    }
    phone.share(json!({ "text": "x".repeat(300_000) }));
    phone.share(json!({}));
    let body = json!({ "filename": "secret-name.desktop", "open": true });
    phone.send(packet::TYPE_SHARE, body, None);
    wait_until("the last one", || computer.names().len() == 1);

    let transfers = computer.transfers();
    let kinds: Vec<_> = transfers.iter().map(|t| t["kind"].as_str()).collect();
    let expected = ["file", "text", "text", "link"].map(Some);
    assert_eq!(kinds, expected);
    assert_eq!(transfers[3]["url"], "https://example.org/secret-page");
    assert!(!transfers[1].to_string().contains("secret"));
    assert_eq!(computer.cli(&["files", "text"]), "secret \u{1b}[31m text");
    assert!(
        computer
            .cli(&["files"])
            .contains("https://example.org/secret-page")
    );
    assert!(!log.exists(), "{:?}", fs::read_to_string(&log));
    computer.daemon.stop();
    let log = computer.daemon.stderr_text();
    assert!(
        !log.contains("secret"),
        "a name, link or text is in the log"
    );
    assert!(!log.contains(&*computer.downloads().to_string_lossy()));
}

#[test]
fn a_chosen_folder_is_used_while_it_exists() {
    let computer = Computer::start(&[]);
    let phone = computer.device(0);
    let chosen = computer.daemon.tmp.path().join("chosen");
    let nowhere = computer.daemon.tmp.path().join("does/not/exist");
    for wrong in ["relative", &nowhere.to_string_lossy()] {
        let args = json!({ "folder": wrong });
        let error = computer.daemon.ipc_call("files", args).error;
        let why = (wrong != "relative").then_some("folder_missing");
        assert_eq!(error.expect("an error").why.as_deref(), why, "{wrong}");
    }
    // Nobody can make a file there, not even root.
    let locked = if cfg!(target_os = "macos") {
        "/System"
    } else if cfg!(windows) {
        r"C:\System Volume Information"
    } else {
        "/sys"
    };
    for locked in [locked, "/proc"] {
        if !Path::new(locked).exists() {
            continue; // a Mac has no /proc, nor has Windows
        }
        let args = json!({ "folder": locked });
        let error = computer.daemon.ipc_call("files", args).error;
        let error = error.expect("an error");
        assert_eq!(error.why.as_deref(), Some("cannot_write"), "{error:?}");
    }
    fs::create_dir(&chosen).expect("mkdir");
    let shown = computer.cli(&["files", "folder", &chosen.to_string_lossy()]);
    assert!(shown.contains(&*chosen.to_string_lossy()));
    assert!(names_in(&chosen).is_empty(), "the try leaves nothing");
    phone.send_file("a", b"1");
    computer.wait_for("done");
    assert_eq!(names_in(&chosen), ["a"]);

    // A drive that was pulled out: its folder is not made again.
    fs::remove_dir_all(&chosen).expect("remove");
    phone.send_file("b", b"2");
    wait_until("b in Downloads", || computer.names() == ["b"]);
    assert!(!chosen.exists());
    assert_eq!(computer.files(json!({}))["why"], "folder_missing");
    let config = computer.daemon.tmp.path().join("config/config.json");
    let config: Value = serde_json::from_slice(&fs::read(config).expect("read")).expect("json");
    assert_eq!(
        config["files"],
        json!({ "receive": false, "send": false, "drag": false, "folder": chosen })
    );
    computer.cli(&["files", "folder", "default"]);
    assert_eq!(computer.files(json!({}))["why"], json!(null));
    assert_eq!(
        computer.files(json!({}))["folder"],
        json!(computer.downloads())
    );
}

#[test]
fn only_partial_files_that_nobody_writes_are_swept() {
    let computer = Computer::start(&[]);
    let downloads = computer.downloads();
    fs::create_dir(&downloads).expect("mkdir");
    let old = SystemTime::now() - Duration::from_secs(25 * 3600);
    let make = |name: &str, time| {
        let file = fs::File::create(downloads.join(name)).expect("create");
        file.set_modified(time).expect("set time");
    };
    make(".deskweave-0123456789abcdef.part", old);
    // Made just now, before its lock.
    make(".deskweave-aaaaaaaaaaaaaaaa.part", SystemTime::now());
    let write = |name: &str| {
        let mut file = fs::File::create(downloads.join(name)).expect("create");
        file.write_all(b"a part").expect("write");
        file
    };
    drop(write(".deskweave-1111111111111111.part"));
    let running = write(".deskweave-cccccccccccccccc.part");
    running.lock().expect("lock");
    make(".deskweave-xyz.part", old);
    make("other.part", old);
    let link = downloads.join(".deskweave-bbbbbbbbbbbbbbbb.part");
    symlink(downloads.join("other.part"), &link).expect("link");
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const NO_LINK: u32 = 0x0020_0000; // FILE_FLAG_OPEN_REPARSE_POINT
        let mut options = fs::File::options();
        let itself = options.write(true).custom_flags(NO_LINK).open(&link);
        let itself = itself.expect("open the link");
        itself.set_modified(old).expect("set time");
    }
    #[cfg(unix)]
    {
        let mut touch = Command::new("touch");
        let touch = touch.args(["-h", "-t", "202001010000"]).arg(&link);
        assert!(output(touch).status.success());
    }
    let left = |name: &str| {
        let folder = downloads.join(name);
        fs::create_dir_all(folder.join("deep")).expect("mkdir");
        make(&format!("{name}/.deskweave-partial"), old);
        let mut options = fs::File::options();
        #[cfg(unix)]
        let folder = options.read(true).open(folder).expect("open");
        #[cfg(windows)]
        let folder = {
            use std::os::windows::fs::OpenOptionsExt;
            const FOLDER: u32 = 0x0200_0000; // FILE_FLAG_BACKUP_SEMANTICS
            let options = options.write(true).custom_flags(FOLDER);
            options.open(folder).expect("open")
        };
        #[cfg(unix)]
        let mode = fs::Permissions::from_mode(0o700);
        #[cfg(unix)]
        folder.set_permissions(mode).expect("chmod");
        folder
    };
    let crashed = left(".deskweave-dddddddddddddddd.part");
    crashed.set_modified(old).expect("set time");
    left(".deskweave-eeeeeeeeeeeeeeee.part"); // not a day old
    // More folders in each other than we ever make. The program lives on, and leaves it alone.
    let name = ".deskweave-ffffffffffffffff.part";
    let deeper = left(name);
    fs::create_dir_all(downloads.join(name).join("d/".repeat(40))).expect("mkdir");
    deeper.set_modified(old).expect("set time");
    drop((crashed, deeper));
    let _phone = computer.device(0);
    let kept = [
        ".deskweave-aaaaaaaaaaaaaaaa.part",
        ".deskweave-bbbbbbbbbbbbbbbb.part",
        ".deskweave-cccccccccccccccc.part",
        ".deskweave-eeeeeeeeeeeeeeee.part",
        ".deskweave-ffffffffffffffff.part",
        ".deskweave-xyz.part",
        "other.part",
    ];
    wait_until("the sweep", || computer.names() == kept);
}

#[cfg(target_os = "linux")]
fn proc_status(computer: &Computer, key: &str) -> u64 {
    proc_status_of(&computer.daemon, key)
}

#[cfg(target_os = "linux")]
fn proc_status_of(daemon: &DaemonGuard, key: &str) -> u64 {
    let pid = daemon.pid().expect("pid");
    let text = fs::read_to_string(format!("/proc/{pid}/status")).expect("status");
    let line = text.lines().find(|l| l.starts_with(key)).expect("line");
    let number = line.split_whitespace().nth(1).expect("number");
    number.parse().expect("a number")
}

#[cfg(target_os = "linux")]
#[test]
fn a_long_transfer_needs_little_memory_and_no_lasting_thread() {
    let computer = Computer::start(&[]);
    let phone = computer.device(0);
    let status = |key: &str| proc_status(&computer, key);
    wait_until("one thread", || status("Threads:") == 1);
    let idle = status("RssAnon:");
    phone.announce("big", 64 << 20);
    let mut stream = phone.accept();
    let block = some_bytes(1 << 20);
    for _ in 0..32 {
        stream.write_all(&block).expect("send");
    }
    wait_until("the first half", || {
        computer.wait_for("running")["bytesDone"].as_u64() > Some(30 << 20)
    });
    let more = status("RssAnon:").saturating_sub(idle);
    assert!(more <= 2048, "{more} KiB more");
    // Asking for the status used a thread too, for a moment.
    wait_until("one thread", || status("Threads:") == 1);
    for _ in 0..32 {
        stream.write_all(&block).expect("send");
        // One job at a time for the disk. But the next one can start before the last thread is idle,
        // and on a busy computer that happens twice in a row. What counts is that none of them lasts.
        assert!(status("Threads:") <= 4);
    }
    finish(stream, b"");
    computer.wait_for("done");
    wait_until("one thread again", || status("Threads:") == 1);
}

/// The daemon answers while the disk still has a job: that one ends at `end` or later. How fast the
/// answer is says more about the computer than about the daemon.
#[track_caller]
fn answers_before(computer: &Computer, end: Instant) {
    assert!(computer.daemon.ipc_call("status", json!({})).ok);
    let late = Instant::now().saturating_duration_since(end);
    assert!(late.is_zero(), "it waited for the disk, {late:?} too long");
}

#[test]
fn a_slow_disk_holds_up_neither_the_program_nor_the_next_file() {
    let computer = Computer::start(&[("DESKWEAVE_DISK_DELAY_MS", "1000")]);
    let delay = Duration::from_millis(1000);
    let phone = computer.device(0);
    phone.announce_of(3, "a", 10);
    phone.announce_of(3, "empty", 0);
    let content = some_bytes(600_000); // three writes
    phone.announce_of(3, "b", 600_000);
    let start = Instant::now();
    finish(phone.accept(), b"0123456789");
    // The sender waits less for its next file than one write of the first takes.
    let second = phone.accept();
    answers_before(&computer, start + delay);
    finish(second, &content);
    wait_until("the first file", || computer.has("a"));
    // The next job began just now.
    answers_before(&computer, Instant::now() + delay / 2);
    wait_until("the empty file", || computer.has("empty"));
    wait_until("all files", || computer.names() == ["a", "b", "empty"]);
    assert!(computer.content("b") == content);
}

#[test]
fn turning_off_waits_until_the_partial_file_is_gone() {
    let computer = Computer::start(&[("DESKWEAVE_DISK_DELAY_MS", "300")]);
    let phone = computer.device(0);
    phone.announce("a", 1000);
    let _stream = phone.accept();
    wait_until("a partial file", || !computer.names().is_empty());
    let id = &phone.peer.id;
    computer.daemon.choose("deny", id, &["files-receive"]);
    assert!(computer.names().is_empty());
}

/// A slow connection is fine, a silent one is not.
#[test]
fn only_silence_ends_a_transfer() {
    let computer = Computer::start(&[SHORT_LIMIT]);
    let mut phone = computer.device(0);
    phone.announce("slow", 10);
    let mut stream = phone.accept();
    for _ in 0..10 {
        thread::sleep(Duration::from_millis(250)); // longer than the limit, all together
        stream.write_all(b"x").expect("send");
        stream.flush().expect("send");
    }
    finish(stream, b"");
    computer.wait_for("done");

    phone.announce("says nothing at all", 10);
    let _stream = phone.accept_tcp();
    let failed = computer.wait_for("failed");
    let error = "could not connect to fetch the file. A firewall on the sending computer may block \
                 deskweaved.";
    assert_eq!(failed["error"], error);

    // Nobody listens there.
    phone.port -= 4;
    phone.announce("not even a port", 10);
    wait_until("one more failure", || computer.transfers().len() == 3);
    assert_eq!(computer.wait_for("failed")["error"], error);
}

/// The sender may count a folder before its first byte, but not for ever.
#[test]
fn only_a_folder_may_be_silent_for_longer_at_first() {
    let computer = Computer::start(&[SHORT_LIMIT, ("DESKWEAVE_FILES_FOLDER_WAIT_MS", "5000")]);
    let other = computer.device(0);
    for is_folder in [false, true] {
        let start = Instant::now();
        match is_folder {
            false => other.announce("silent", 10),
            true => other.announce_folder("silent", json!({}), -1),
        }
        let _silent = other.accept();
        wait_until("it has failed", || {
            let all = computer.transfers();
            all.len() == 1 + usize::from(is_folder) && all[0]["state"] == "failed"
        });
        assert_eq!(start.elapsed() >= Duration::from_secs(5), is_folder);
    }
}

#[test]
fn only_the_ports_for_files_are_called() {
    let computer = Computer::start(&[]);
    let mut phone = computer.device(0);
    phone.listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
    phone.listener.set_nonblocking(true).expect("nonblocking");
    phone.port = phone.listener.local_addr().expect("address").port();
    phone.announce("other port", 10);
    assert_eq!(computer.wait_for("failed")["error"], "no usable port");
    assert!(phone.is_not_called());
}

#[test]
fn devices_do_not_change_each_others_transfers() {
    let computer = Computer::start(&[]);
    let one = computer.device(0);
    let two = computer.device(1);
    one.announce_of(3, "one", 3);
    let first = one.accept();
    two.announce_of(3, "two", 3);
    let mut second = two.accept();
    wait_until("two transfers", || computer.transfers().len() == 2);
    // From the older one, so that "the newest transfer" is the wrong answer.
    one.send(
        packet::TYPE_SHARE_UPDATE,
        json!({ "numberOfFiles": 2 }),
        None,
    );
    one.sync();
    let find = |device: &Device| {
        let all = computer.transfers();
        let mine = |t: &Value| t["device"] == device.peer.id.as_str() && t["kind"] == "file";
        all.into_iter().find(mine).expect("a transfer")
    };
    assert_eq!(
        (&find(&one)["files"], &find(&two)["files"]),
        (&json!(2), &json!(3))
    );
    computer.cancel(&find(&two)["id"]);
    assert!(is_closed(&mut second.sock));
    assert_eq!(find(&one)["state"], "running");
    finish(first, b"one");
    wait_until("the other file", || find(&one)["filesDone"] == 1);
    assert_eq!(find(&two)["state"], "cancelled");
    wait_until("only what is complete", || computer.names() == ["one"]);
}

#[test]
fn turning_off_does_not_wait_for_ever_for_the_disk() {
    let computer = Computer::start(&[("DESKWEAVE_DISK_DELAY_MS", "2500")]);
    let phone = computer.device(0);
    thread::sleep(Duration::from_millis(1200)); // the call after "allow" would close the link, too
    phone.announce("a", 1000);
    let mut stream = phone.accept();
    stream.write_all(&[0; 10]).expect("send");
    let off = json!({ "id": phone.peer.id, "features": ["files-receive"] });
    let start = Instant::now();
    thread::scope(|scope| {
        let answer = scope.spawn(|| computer.daemon.ipc_call("deny", off));
        // The command gives up waiting after 2 s.
        let soon = start + Duration::from_secs(2);
        while !phone.peer.is_closed() {
            assert!(Instant::now() < soon, "the link waits for the disk");
            thread::sleep(Duration::from_millis(20));
        }
        answers_before(&computer, soon);
        let answer = answer.join().expect("answer").result.expect("result");
        assert!(
            answer["warning"]
                .as_str()
                .is_some_and(|w| w.contains("slow"))
        );
    });
    assert!(start.elapsed() < Duration::from_millis(2500));
    // The job that was running deletes its file when it ends.
    thread::sleep(Duration::from_secs(4));
    wait_until("no partial file", || computer.names().is_empty());
}

/// A file that waits to be fetched can send on the link, too.
#[test]
fn a_change_ends_the_link_also_while_a_file_is_offered() {
    let computer = Computer::sending(&[]);
    let phone = computer.device(0);
    computer.send(&phone.peer.id, &[&computer.file("a", b"content")]);
    phone.share_number(0);
    let start = Instant::now();
    let id = &phone.peer.id;
    computer.daemon.choose("deny", id, &["files-receive"]);
    // Before the offer ends by itself, after 20 s.
    while !phone.peer.is_closed() {
        assert!(start.elapsed() < Duration::from_secs(10), "still open");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_device_cannot_make_an_endless_queue() {
    let computer = Computer::start(&[("DESKWEAVE_FILES_BATCH_GAP_MS", "300")]);
    let phone = computer.device(0);
    phone.announce_of(2000, "first", 10);
    let first = phone.accept();
    for i in 0..1030 {
        phone.announce_of(2000, &format!("{i}"), 0);
    }
    phone.sync();
    let refused = || {
        let log = computer.daemon.stderr_text();
        log.matches("too many files wait").count()
    };
    wait_until("the refusals", || refused() >= 1030 - 1024);
    assert_eq!(refused(), 1030 - 1024);
    finish(first, b"0123456789");
    let failed = computer.wait_for("failed");
    assert_eq!(failed["error"], "too many files at once: 6 left out");
    assert_eq!(failed["filesDone"], 1025);
}

/// A phone that says nothing holds up only itself.
#[test]
fn a_silent_device_does_not_hold_up_another() {
    let computer = Computer::start(&[LONGER_LIMIT]);
    let silent = computer.device(0);
    let other = computer.device(1);
    silent.announce("never", 1000);
    let mut stream = silent.accept();
    stream.write_all(b"only this").expect("send");
    stream.flush().expect("send");
    other.send_file("arrives", b"content");
    wait_until("the other file", || computer.has("arrives"));
    assert!(is_closed(&mut stream.sock));
    wait_until("no partial file", || computer.names() == ["arrives"]);
}

#[test]
fn hostile_names_stay_in_the_folder_and_replace_nothing() {
    let computer = Computer::start(&[]);
    let phone = computer.device(0);
    let outside = computer.daemon.tmp.path().join("outside");
    fs::write(&outside, "untouched").expect("write");
    let downloads = computer.downloads();
    fs::create_dir(&downloads).expect("mkdir");
    symlink(&outside, downloads.join("a.txt")).expect("link");
    let nowhere = computer.daemon.tmp.path().join("nowhere");
    symlink(&nowhere, downloads.join("b.txt")).expect("link");
    let before = names_in(computer.daemon.tmp.path());
    let names = [
        "a.txt",
        "b.txt",
        "../outside",
        "../../../../tmp/x",
        "/etc/passwd",
        "a/b/",
        "..",
        "",
        ".bashrc",
        "a\nb",
        "Report\u{202e}fdp.exe",
    ];
    for name in names {
        phone.send_file(name, b"new");
        wait_until("done", || {
            let newest = computer.transfers().into_iter().next();
            newest.is_some_and(|t| t["state"] == "done")
        });
    }
    wait_until("all files", || computer.names().len() == names.len() + 2);
    let expected = [
        "Reportfdp.exe",
        "_",
        "_bashrc",
        "a 2.txt",
        "a.txt",
        "a_b",
        "b 2.txt",
        "b.txt",
        "file",
        "file 2",
        "outside",
        "passwd",
        "x",
    ];
    assert_eq!(computer.names(), expected);
    assert_eq!(fs::read(&outside).expect("read"), b"untouched");
    assert!(!nowhere.exists());
    assert_eq!(names_in(computer.daemon.tmp.path()), before);
}

#[test]
fn a_wrong_certificate_gets_nothing_written() {
    let computer = Computer::start(&[]);
    let phone = computer.device(0);
    // Another certificate for the same ID.
    phone.announce("a", 5);
    let (cert, key) = make_cert_with_cn(&phone.peer.id);
    let mut stream = phone.accept_as(cert, key);
    let _ = stream.write_all(b"12345");
    computer.wait_for("failed");
    // The right certificate, but not its key.
    phone.announce("b", 5);
    let stolen = make_mismatched_certified_key(phone.peer.cert_der.clone());
    let tls = ServerConnection::new(raw_server_cfg_with(stolen)).expect("tls");
    let mut stream = StreamOwned::new(tls, phone.accept_tcp());
    let _ = stream.write_all(b"12345");
    wait_until("both failed", || {
        let transfers = computer.transfers();
        transfers.len() == 2 && transfers.iter().all(|t| t["state"] == "failed")
    });
    computer.wait_until_empty();
}

#[test]
fn files_that_would_fill_the_disk_are_refused() {
    let free = (200_u64 << 20).to_string();
    let computer = Computer::start(&[("DESKWEAVE_DISK_FREE_BYTES", &free)]);
    let phone = computer.device(0);
    let too_big = "the file is too big";
    for (size, error) in [
        (101 << 20, "not enough free disk space"),
        (i64::MAX, too_big),
        ((16 << 40) + 1, too_big),
        (-2, too_big),
        (i64::MIN, too_big),
    ] {
        let known = computer.transfers().len();
        phone.announce("big", size);
        let start = Instant::now();
        let mut stream = phone.accept();
        // The sender notices at once, not after its own time limit.
        let _ = stream.write_all(&[0; 10]);
        assert!(is_closed(&mut stream.sock), "{size}");
        assert!(start.elapsed() < Duration::from_secs(5));
        wait_until("one more transfer", || {
            computer.transfers().len() == known + 1
        });
        assert_eq!(computer.wait_for("failed")["error"], error, "{size}");
    }
    phone.announce("fits", 100 << 20);
    let mut stream = phone.accept();
    stream.write_all(&[0; 10]).expect("send");
    stream.flush().expect("send");
    wait_until("a partial file", || computer.names().len() == 1);
    drop(stream);
    computer.wait_for("failed");
    computer.wait_until_empty();
}

/// The announced size is a lie: the check goes on while the data comes.
#[test]
fn endless_data_stops_at_the_reserve() {
    let free = (120_u64 << 20).to_string();
    let computer = Computer::start(&[("DESKWEAVE_DISK_FREE_BYTES", &free)]);
    let phone = computer.device(0);
    phone.announce("endless", -1);
    let mut stream = phone.accept();
    let block = some_bytes(1 << 20);
    wait_until("a partial file", || computer.names().len() == 1);
    let sent = (0..200)
        .take_while(|_| stream.write_all(&block).is_ok())
        .count();
    assert!(sent < 40, "{sent} MiB");
    let failed = computer.wait_for("failed");
    assert_eq!(failed["error"], "not enough free disk space");
    computer.wait_until_empty();
}

#[test]
fn empty_files_without_end_stop_at_the_limit() {
    let computer = Computer::start(&[("DESKWEAVE_DISK_FREE_FILES", "9999")]);
    let phone = computer.device(0);
    phone.announce("empty", 0);
    computer.wait_for("failed");
    assert!(computer.names().is_empty());
}

#[test]
fn a_batch_is_sent_one_file_at_a_time() {
    let mut computer = Computer::sending(&[]);
    let phone = computer.phone(0);
    // From the folder that the command runs in, which is not that of the daemon.
    let first = fs::read("Cargo.toml").expect("read");
    let last = some_bytes(700_000);
    let empty = computer.file("secret-empty", b"");
    // Windows has no such names.
    let name = ["secret \u{1b}[31m\n", "secret \u{e9} other"][usize::from(cfg!(windows))];
    let other = computer.file(name, &last);
    let link = "https://example.org/secret-page";
    let bytes = first.len() + last.len();
    let body = |name: &str, path: &str| {
        let modified = u64::try_from(modified(path)).expect("small");
        json!({
            "filename": name, "lastModified": modified,
            "numberOfFiles": 3, "totalPayloadSize": bytes,
        })
    };
    let args = ["send", "Phone", link, "Cargo.toml", "--", &empty, &other];
    let out = thread::scope(|scope| {
        let command = scope.spawn(|| computer.cli(&args));
        wait_until("the first file", || phone.shares().len() == 2);
        let shares = phone.shares();
        assert_eq!(json!(shares[0].body), json!({ "url": link }));
        assert_eq!(json!(shares[1].body), body("Cargo.toml", "Cargo.toml"));
        assert_eq!(shares[1].payload_size, Some(first.len() as i64));
        let running = computer.wait_for("running");
        assert_eq!(
            (&running["direction"], &running["name"], &running["files"]),
            (&json!("out"), &json!("Cargo.toml"), &json!(3))
        );
        thread::sleep(Duration::from_millis(300));
        assert_eq!(phone.shares().len(), 2, "the next one, before its turn");
        assert!(phone.fetch(&shares[1]).rest() == (first.clone(), true));

        wait_until("the other files", || phone.shares().len() == 4);
        let shares = phone.shares();
        assert_eq!(json!(shares[2].body), body("secret-empty", &empty));
        assert_eq!(shares[2].payload_size, None);
        assert!(shares[2].payload_transfer_info.is_none());
        assert_eq!(json!(shares[3].body), body(name, &other));
        assert!(phone.fetch(&shares[3]).rest() == (last.clone(), true));
        command.join().expect("the command")
    });
    assert!(out.contains("files cancel 1") && out.ends_with("sent 3 files\n"));
    let done = computer.wait_for("done");
    assert_eq!(
        (&done["filesDone"], &done["bytesDone"], &done["bytes"]),
        (&json!(3), &json!(bytes), &json!(bytes))
    );
    assert!(done["name"].is_null(), "a file still goes");
    computer.daemon.stop();
    let log = computer.daemon.stderr_text();
    assert!(!log.contains("secret") && !log.contains("Cargo.toml"));
    assert!(!log.contains(&*computer.daemon.tmp.path().join("s").to_string_lossy()));
}

#[test]
fn one_wrong_item_stops_the_whole_command() {
    let computer = Computer::sending(&[]);
    let phone = computer.phone(0);
    let good = computer.file("good", b"1");
    let path = |name: &str| {
        let path = computer.daemon.tmp.path().join(name);
        path.to_string_lossy().into_owned()
    };
    let (folder, pipe, missing) = (path("folder"), path("pipe"), path("missing"));
    fs::create_dir(&folder).expect("mkdir");
    #[cfg(unix)]
    assert!(output(Command::new("mkfifo").arg(&pipe)).status.success());
    #[cfg(unix)]
    let special = [
        (
            &*folder,
            "'folder' is a folder, and Phone cannot take folders",
        ),
        ("/", "'/' is a folder, and Phone cannot take folders"),
        (&*pipe, "'pipe' is not a file"),
        ("/dev/null", "'null' is not a file"),
    ];
    #[cfg(windows)]
    let special = [
        (
            &*folder,
            "'folder' is a folder, and Phone cannot take folders",
        ),
        (r"C:\", r"'C:\' is a folder, and Phone cannot take folders"),
        (r"\\.\pipe\nobody", "'nobody': "),
        ("NUL", r"'\\.\NUL': "),
        ("CON", r"'\\.\CON': "),
    ];
    let no_file = format!("'missing': {NO_FILE}");
    let usual = [(&*missing, &*no_file), ("", "'' cannot be sent")];
    for (wrong, error) in special.into_iter().chain(usual) {
        let args = ["send", "Phone", "https://example.org/", &good, wrong];
        let stderr = computer.cli_fails(&args);
        assert!(stderr.contains(error), "{stderr}");
    }
    // After `--`, this is a file.
    let stderr = computer.cli_fails(&["send", "Phone", "--", "https://example.org/a"]);
    // Windows makes one `/` of two, and there is no folder `https:`, or it says that the name is wrong.
    let error = ["'a': No such file", "'a': "][usize::from(cfg!(windows))];
    assert!(stderr.contains(error), "{stderr}");
    // A command has at most 32767 characters there, so the daemon is what refuses them.
    let (many, error) = match cfg!(windows) {
        true => (16_000, "more than 10000 files at once"),
        false => (30_000, "too many at once"),
    };
    let many = [&["send", "Phone"][..], &vec!["x"; many]].concat();
    let stderr = computer.cli_fails(&many);
    assert!(stderr.contains(error), "{stderr}");
    let stderr = computer.cli_fails(&["send", "Nobody", &good]);
    assert!(stderr.contains("device not found"), "{stderr}");

    let id = &*phone.peer.id;
    for (args, error) in [
        (json!({ "id": id, "paths": ["relative"] }), "absolute"),
        (
            json!({ "id": id, "paths": vec!["/some/folder/x"; 10_001] }),
            "10000",
        ),
        (json!({ "id": id, "urls": ["file:///x"] }), "web address"),
        (
            json!({ "id": id, "urls": ["https://x/\u{202e}"] }),
            "web address",
        ),
        (json!({ "id": id, "paths": good }), "'paths'"),
        (json!({ "paths": [good] }), "'id'"),
    ] {
        let refusal = computer.refuses_to_send(args);
        assert!(refusal.contains(error), "{refusal}");
    }
    for wrong in [&folder, &pipe, &missing] {
        computer.refuses_to_send(json!({ "id": id, "paths": [good, wrong] }));
    }
    assert!(computer.transfers().is_empty());
    // Only what came after all this arrives.
    let out = computer.cli(&["send", "Phone", "https://example.org/last"]);
    assert_eq!(out, "sent\n");
    let share = phone.share_number(0);
    assert_eq!(share.body["url"], "https://example.org/last");
    assert!(computer.transfers().is_empty());
}

#[test]
fn only_a_paired_device_that_takes_files_gets_them() {
    let mut computer = Computer::start(&[]);
    let good = computer.file("good", b"1");
    let phone = computer.device(0);
    let id = phone.peer.id.clone();
    let refusal = || computer.refuses_to_send(json!({ "id": id, "paths": [good] }));
    let help = format!("deskweave allow {id} files");
    assert!(refusal().contains(&help), "{}", refusal());
    computer.cli(&["unpair", &id]);
    assert_eq!(refusal(), "not paired");
    assert!(phone.shares().is_empty());
    drop(phone);
    computer.daemon.allow = &["files"];

    let mut takes_nothing = common::capabilities();
    takes_nothing.incoming.retain(|t| *t != packet::TYPE_SHARE);
    let id = "7".repeat(32);
    let peer = RawLinkPeer::connect_and_pair_as(&computer.daemon, &id, "Other", takes_nothing);
    let refusal = || computer.refuses_to_send(json!({ "id": id, "paths": [good] }));
    assert_eq!(
        refusal(),
        "Other does not take files from here. Allow it there too."
    );
    drop(peer);
    wait_until("the link is gone", || {
        refusal() == "device is not connected"
    });
}

/// Another certificate for the same ID, and the right one without its key.
#[test]
fn a_file_goes_only_to_the_paired_certificate() {
    let computer = Computer::sending(&[]);
    let phone = computer.device(0);
    let path = computer.file("a", &some_bytes(5000));
    let (cert, key) = make_cert_with_cn(&phone.peer.id);
    let stolen = make_mismatched_certified_key(phone.peer.cert_der.clone());
    for (n, ck) in [matching_ck(cert, key), stolen].into_iter().enumerate() {
        let id = computer.send(&phone.peer.id, &[&path]);
        let (content, ended) = phone.fetch_as(&phone.share_number(n), ck).rest();
        assert!(content.is_empty() && !ended);
        computer.wait_for_failure(id);
    }
}

#[test]
fn a_file_that_changes_is_never_wrong_and_complete() {
    let computer = Computer::sending(&[]);
    let phone = computer.device(0);
    let path = computer.long_file();
    let id = computer.send(&phone.peer.id, &[&path]);
    let mut stream = phone.fetch(&phone.share_number(0));
    stream.read(1000);
    let file = fs::File::options().write(true).open(&path).expect("open");
    file.set_len(1000).expect("shrink");
    assert!(stream.is_broken_off());
    let error = computer.wait_for_failure(id);
    assert_eq!(error, "'long': it became shorter while it was sent");

    let path = computer.file("log", &some_bytes(1000));
    computer.send(&phone.peer.id, &[&path]);
    let share = phone.share_number(1);
    fs::write(&path, some_bytes(2000)).expect("write");
    assert!(phone.fetch(&share).rest() == (some_bytes(1000), true));
    computer.wait_for("done");
}

#[test]
fn a_transfer_can_be_stopped_from_both_sides() {
    let computer = Computer::sending(&[("DESKWEAVE_FILES_LINK_WAIT_MS", "1000")]);
    let mut phone = computer.device(0);
    let id = phone.peer.id.clone();
    let (long, small) = (computer.long_file(), computer.file("small", b"small"));
    let start = |phone: &Device| {
        let known = phone.shares().len();
        let transfer = computer.send(&id, &[&long, &small]);
        let mut stream = phone.fetch(&phone.share_number(known));
        stream.read(1000);
        (transfer, stream)
    };

    let (transfer, stream) = start(&phone);
    drop(stream);
    let error = computer.wait_for_failure(transfer);
    assert!(error.contains("the device stopped it"), "{error}");

    let (transfer, mut stream) = start(&phone);
    computer.cancel(transfer);
    assert!(stream.is_broken_off());
    assert_eq!(computer.transfer(transfer)["state"], "cancelled");

    let (_, mut stream) = start(&phone);
    phone.share(json!({ "text": "received" }));
    wait_until("the text", || computer.transfers()[0]["kind"] == "text");
    computer.daemon.choose("deny", &id, &["files-send"]);
    assert_eq!(computer.transfers().len(), 1); // the text
    assert!(stream.is_broken_off());
    phone.choose("allow", &["files"]);

    // Taken away, while the device could still connect.
    computer.send(&id, &[&small]);
    let share = phone.share_number(0);
    computer.daemon.choose("deny", &id, &["files-send"]);
    let port = share.payload_port().expect("a port");
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
    phone.choose("allow", &["files"]);

    // While another device may still get files, it is a failure like others.
    let other = computer.device(1);
    for args in [&["deny", &id, "files-send"][..], &["unpair", &id]] {
        let (transfer, mut stream) = start(&phone);
        computer.cli(args);
        assert!(stream.is_broken_off());
        let error = computer.wait_for_failure(transfer);
        assert!(error.contains("no longer allowed"), "{error}");
        if args[0] == "deny" {
            phone.choose("allow", &["files"]);
        }
    }

    let phone = other;
    let id = phone.peer.id.clone();
    let transfer = computer.send(&id, &[&long, &small]);
    let mut stream = phone.fetch(&phone.share_number(0));
    stream.read(1000);
    drop(phone);
    computer.daemon.wait_for_the_end_of_the_link(&id);
    let start = Instant::now();
    let (content, ended) = stream.rest();
    assert!(ended && content.len() as u64 == LONG - 1000, "it goes on");
    let error = computer.wait_for_failure(transfer);
    assert_eq!(error, "'small': device is not connected");
    assert!(start.elapsed() > Duration::from_millis(900), "too early");
}

#[test]
fn files_behind_a_break_of_the_link_are_sent() {
    let computer = Computer::sending(&[]);
    let mut phone = computer.device(0);
    let id = phone.peer.id.clone();
    let paths = ["a", "b", "c"].map(|name| computer.file(name, name.as_bytes()));
    // While the first one is fetched, the link ends.
    let until_the_second = |phone: &mut Device| {
        let known = phone.shares().len();
        let transfer = computer.send(&id, &paths);
        let mut stream = phone.fetch(&phone.share_number(known));
        phone.hang_up();
        assert!(stream.rest() == (b"a".to_vec(), true));
        wait_until("the second file", || {
            computer.transfer(transfer)["name"] == "b"
        });
        transfer
    };

    let transfer = until_the_second(&mut phone);
    phone.peer.connect_again(&computer.daemon);
    // The device never hears of this one.
    let lost = phone.share_number(0);
    assert_eq!(
        (&lost.body["filename"], lost.body.get("again")),
        (&json!("b"), None)
    );
    // Twice, as when two calls cross.
    for _ in 0..2 {
        phone.hang_up();
        phone.peer.connect_again(&computer.daemon);
        let share = phone.share_number(0);
        assert_eq!(share.body["again"], true);
        assert_eq!(
            (share.id, share.payload_port(), share.payload_size),
            (lost.id, lost.payload_port(), lost.payload_size)
        );
    }
    assert!(phone.fetch(&phone.share_number(0)).rest() == (b"b".to_vec(), true));
    let last = phone.share_number(1);
    assert_eq!(
        (&last.body["filename"], last.body.get("again")),
        (&json!("c"), None)
    );
    // Weave 0.1.0 takes the repeated news for another file, and would call the old port for it.
    assert_ne!(last.payload_port(), lost.payload_port());
    assert!(phone.fetch(&last).rest() == (b"c".to_vec(), true));
    computer.wait_for_the_end(transfer);
    assert_eq!(computer.transfer(transfer)["filesDone"], 3);

    // It can be stopped while it waits.
    let transfer = until_the_second(&mut phone);
    computer.cancel(transfer);
    assert_eq!(computer.transfer(transfer)["state"], "cancelled");
    phone.peer.connect_again(&computer.daemon);
    phone.sync();
    assert!(phone.shares().is_empty());

    // Nobody waits for a device that may not get files any more, or was removed.
    let _other = computer.device(1); // else sending is off then, and forgets its transfers
    for args in [&["deny", &id, "files-send"][..], &["unpair", &id]] {
        let transfer = until_the_second(&mut phone);
        let start = Instant::now();
        computer.cli(args);
        let error = computer.wait_for_failure(transfer);
        let expected = ["no longer allowed", "device not found"];
        assert!(expected.iter().any(|text| error.contains(text)), "{error}");
        assert!(start.elapsed() < Duration::from_secs(6), "it waited");
        if args[0] == "deny" {
            phone.choose("allow", &["files"]);
        }
    }
}

#[test]
fn a_folder_whose_news_was_lost_is_announced_again() {
    let computer = Computer::sending(&[]);
    let mut phone = computer.device(0);
    let path = computer.folder("things", 1);
    let transfer = computer.send(&phone.peer.id, &[&path]);
    let lost = phone.share_number(0);
    phone.hang_up();
    phone.peer.connect_again(&computer.daemon);
    let mut share = phone.share_number(0);
    assert_eq!(share.packet_type, packet::TYPE_FOLDER);
    assert_eq!(share.body.remove("again"), Some(json!(true)));
    assert_eq!(share, lost);
    assert!(phone.fetch(&share).rest().1);
    computer.wait_for_the_end(transfer);
}

#[test]
fn a_folder_that_is_announced_again_arrives_once() {
    let computer = Computer::start(&[]);
    let mut phone = computer.device(0);
    let content = [file("a", b"1", 0), b"E".to_vec()].concat();
    let body = json!({ "name": "things", "entries": 1, "bytes": 1, "numberOfFiles": 1 });
    let mut offer = Packet::new(packet::TYPE_FOLDER, body.as_object().cloned().expect("map"));
    offer.with_payload_info(None, phone.port);
    phone.peer.send(&offer);
    let call = phone.accept_tcp();
    phone.hang_up();
    phone.peer.connect_again(&computer.daemon);
    offer.body.insert("again".to_owned(), json!(true));
    phone.peer.send(&offer);
    phone.sync();
    finish(phone.answer(call), &content);
    wait_until("the folder", || computer.names() == ["things"]);
    assert!(phone.is_not_called());
    let transfers = computer.transfers();
    assert_eq!(transfers.iter().filter(|t| t["kind"] == "file").count(), 1);
}

/// It has no connection, so nobody would notice that the news of it was lost.
#[test]
fn an_empty_file_that_may_be_lost_is_not_called_sent() {
    let computer = Computer::sending(&[LONGER_LIMIT]);
    let mut phone = computer.phone(0);
    let paths = [("a", "a"), ("empty", ""), ("b", "b")];
    let paths = paths.map(|(name, content)| computer.file(name, content.as_bytes()));
    let transfer = computer.send(&phone.peer.id, &paths);
    assert!(phone.fetch(&phone.share_number(0)).rest().1);
    // The device sleeps, and hears of neither.
    wait_until("the news", || phone.shares().len() == 3);
    phone.hang_up();
    phone.peer.connect_again(&computer.daemon);
    let error = computer.wait_for_failure(transfer);
    assert!(error.starts_with("'b': "), "{error}");
    assert!(phone.shares().is_empty());
}

#[test]
fn a_file_that_is_announced_again_arrives_once() {
    // Slow, so that a file is still saved when the next one is announced.
    let computer = Computer::start(&[("DESKWEAVE_DISK_DELAY_MS", "200")]);
    let mut phone = computer.device(0);
    phone.offer(1, "a", 1, false);
    finish(phone.accept(), b"1");
    phone.offer(2, "x", 5, false);
    // The computer is just connecting when the link is replaced.
    let call = phone.accept_tcp();
    phone.hang_up();
    phone.peer.connect_again(&computer.daemon);
    phone.offer(2, "x", 5, true);
    phone.sync();
    finish(phone.answer(call), b"first");
    // This was late. And from another folder comes one with the same name and size, whose first news was lost.
    phone.offer(2, "x", 5, true);
    phone.offer(3, "x", 5, true);
    finish(phone.accept(), b"other");
    wait_until("all files", || computer.names() == ["a", "x", "x 2"]);
    assert_eq!(computer.content("x"), b"first");
    assert_eq!(computer.content("x 2"), b"other");
    let done = computer.transfers();
    let done: Vec<_> = done.iter().filter(|t| t["kind"] == "file").collect();
    assert_eq!(done.len(), 1);
    computer.wait_for_the_end(1);
    phone.offer(3, "x", 5, true);
    assert!(phone.is_not_called());
    // A phone can give two files the same number.
    phone.offer(3, "x", 5, false);
    finish(phone.accept(), b"third");
    wait_until("the third", || computer.has("x 3"));
}

/// The sender was away when the computer called it.
#[test]
fn a_file_that_could_not_be_fetched_can_come_again() {
    let computer = Computer::start(&[]);
    let mut phone = computer.device(0);
    phone.port -= 4; // nobody is there
    phone.offer(7, "a", 1, false);
    let error = computer.wait_for("failed")["error"].to_string();
    assert!(error.contains("could not connect"), "{error}");
    phone.listener = TcpListener::bind((Ipv4Addr::LOCALHOST, phone.port)).expect("bind");
    phone.listener.set_nonblocking(true).expect("nonblocking");
    phone.offer(7, "a", 1, true);
    finish(phone.accept(), b"1");
    wait_until("the file", || computer.names() == ["a"]);
}

/// A slow disk still has the file before it when the news comes again.
#[test]
fn a_waiting_file_is_called_again() {
    // Windows alone needs 2 s until it says that nobody is at a port.
    let computer = Computer::start(&[("DESKWEAVE_DISK_DELAY_MS", "1000")]);
    let mut phone = computer.device(0);
    phone.offer(1, "a", 1, false);
    finish(phone.accept(), b"1");
    phone.port -= 4; // nobody is there
    phone.offer(2, "b", 1, false);
    computer
        .daemon
        .wait_for_log(&format!("connect to port {}", phone.port));
    phone.listener = TcpListener::bind((Ipv4Addr::LOCALHOST, phone.port)).expect("bind");
    phone.listener.set_nonblocking(true).expect("nonblocking");
    phone.offer(2, "b", 1, true);
    let second = phone.accept();
    // This one was late, and the connection is good.
    phone.offer(2, "b", 1, true);
    assert!(phone.is_not_called());
    assert!(!computer.has("a"), "too late to see it");
    finish(second, b"2");
    wait_until("the first file", || computer.has("a"));
    wait_until("both files", || computer.names() == ["a", "b"]);
    assert_eq!(computer.transfers().len(), 1);
}

/// The first call did not get through, or was ended here.
#[test]
fn a_repeated_offer_can_be_a_new_try() {
    let computer = Computer::start(&[]);
    let mut phone = computer.device(0);
    // While another device may still send, nothing is forgotten.
    let _other = computer.device(1);
    phone.offer(1, "a", 1, false);
    let call = phone.accept_tcp();
    phone.choose("deny", &["files-receive"]);
    assert!(is_closed(&mut { call }));
    phone.choose("allow", &["files-receive"]);
    phone.offer(1, "a", 1, true);
    finish(phone.accept(), b"1");
    wait_until("the file", || computer.names() == ["a"]);

    // What was cancelled stays cancelled, and the sender hears of it.
    phone.offer(2, "b", 1, false);
    let call = phone.accept_tcp();
    computer.cancel(&computer.transfers()[0]["id"]);
    assert!(is_closed(&mut { call }));
    phone.offer(2, "b", 1, true);
    assert!(phone.is_refused());

    // An empty file and the one behind it are sent at once, so they can have the same number.
    phone.offer(3, "empty", 0, false);
    phone.offer(3, "c", 1, true);
    finish(phone.accept(), b"3");
    wait_until("all files", || computer.names() == ["a", "c", "empty"]);
}

#[test]
fn files_that_wait_here_outlive_a_break_of_the_link() {
    let wait = Duration::from_secs(3);
    let computer = Computer::start(&[("DESKWEAVE_FILES_LINK_WAIT_MS", "3000")]);
    let mut phone = computer.device(0);
    let files = |state| {
        let transfers = computer.transfers().into_iter();
        transfers.filter(|t| t["state"] == state).count()
    };
    // All are announced at once, as a phone does it. The link ends while the first one comes.
    let until_the_second = |phone: &mut Device| {
        let names = ["a", "b", "c", "d"];
        names.iter().for_each(|name| phone.announce_of(4, name, 1));
        let first = phone.accept();
        phone.hang_up();
        finish(first, b"1");
        wait_until("the second file", || computer.transfers()[0]["name"] == "b");
        Instant::now()
    };

    until_the_second(&mut phone);
    phone.peer.connect_again(&computer.daemon);
    for _ in 0..3 {
        finish(phone.accept(), b"1");
    }
    wait_until("the end", || files("done") == 1);
    assert_eq!(computer.names(), ["a", "b", "c", "d"]);

    // It stays away. Only the second one waits for it.
    let start = until_the_second(&mut phone);
    wait_until("the end", || files("failed") == 3);
    let took = start.elapsed();
    assert!(took > wait * 9 / 10 && took < wait * 2, "{took:?}");
    let error = &computer.transfers()[0]["error"];
    assert_eq!(error, "the device is not connected");
    while phone.listener.accept().is_ok() {} // the call for the second one

    phone.peer.connect_again(&computer.daemon);
    until_the_second(&mut phone);
    let names = computer.names();
    computer.cancel(&computer.transfers()[0]["id"]);
    assert_eq!(files("cancelled"), 1);
    phone.peer.connect_again(&computer.daemon);
    phone.sync();
    assert_eq!(computer.names(), names);
}

/// The sender could not hear of the cancel, and goes on when the link is back.
#[test]
fn what_is_cancelled_during_a_break_does_not_go_on_after_it() {
    let computer = Computer::start(&[]);
    let mut phone = computer.device(0);
    let offer = |phone: &Device, id: i64, name: &str, size: i64, again: bool| {
        let body =
            json!({ "filename": name, "numberOfFiles": 3, "totalPayloadSize": 3, "again": again });
        phone.offer_as(id, size, body);
    };
    offer(&phone, 1, "a", 1, false);
    finish(phone.accept(), b"1");
    wait_until("the first file", || computer.names() == ["a"]);
    // It has its name a moment before it counts as here.
    wait_until("its end", || computer.transfers()[0]["filesDone"] == 1);
    phone.hang_up();
    let stopped = computer.transfers()[0]["id"].clone();
    computer.cancel(stopped);
    phone.peer.connect_again(&computer.daemon);
    // This one is here, and "refused" would be wrong.
    offer(&phone, 1, "a", 1, true);
    assert!(phone.is_not_called());
    // The news of the next one was not sent before, or was lost with the link. It is told at once each time.
    for again in [false, true] {
        offer(&phone, 3, "b", 1, again);
        assert!(phone.is_refused());
    }
    phone.sync();
    assert_eq!(computer.names(), ["a"]);
    let transfers = || {
        let mut transfers = computer.transfers();
        transfers.retain(|t| t["kind"] == "file");
        transfers
    };
    assert_eq!(transfers().len(), 1);
    assert_eq!(transfers()[0]["state"], "cancelled");

    // The same files are sent once more after all.
    for (id, name) in [(4, "a"), (5, "b"), (6, "c")] {
        offer(&phone, id, name, 1, false);
        finish(phone.accept(), b"1");
    }
    wait_until("the end", || transfers()[0]["state"] == "done");
    assert_eq!(computer.names(), ["a", "a 2", "b", "c"]);
    assert_eq!(transfers().len(), 2);
}

#[test]
fn another_transfer_is_welcome_after_a_cancel() {
    let computer = Computer::start(&[LONGER_LIMIT]);
    let phone = computer.device(0);
    let arrives = |name: &str, files: u64, bytes: u64| {
        let body = json!({ "filename": name, "numberOfFiles": files, "totalPayloadSize": bytes });
        phone.send(packet::TYPE_SHARE, body, Some(1));
        finish(phone.accept(), b"1");
        wait_until("the file", || computer.has(name));
    };
    let cancel = || computer.cancel(&computer.transfers()[0]["id"]);
    // The same bytes and number of files, after a file was cut off and the short limit (30 s) has passed.
    phone.offer_as(1, 1, one_of(2, "cut off"));
    let call = phone.accept();
    cancel();
    drop(call);
    thread::sleep(Duration::from_millis(5100));
    arrives("later", 2, 2);
    cancel();
    // Other bytes, and another number of files.
    for (n, files, bytes) in [(0, 3, 4), (1, 4, 3)] {
        arrives(&format!("first {n}"), 3, 3);
        cancel();
        arrives(&format!("next {n}"), files, bytes);
        cancel();
    }
}

/// Those files have the same two totals as what was cancelled, so it could be going on.
#[test]
fn the_same_files_in_another_order_are_welcome_after_a_cancel() {
    let computer = Computer::start(&[]);
    let phone = computer.device(0);
    let offer = |id, name| phone.offer_as(id, 1, one_of(3, name));
    let on_the_way = Duration::from_millis(2100);
    let cancel = || computer.cancel(&computer.transfers()[0]["id"]);
    offer(1, "a");
    finish(phone.accept(), b"1");
    wait_until("the first file", || computer.names() == ["a"]);
    offer(2, "b");
    let call = phone.accept_tcp();
    cancel();
    assert!(is_closed(&mut { call }));
    offer(3, "c");
    assert!(phone.is_refused());
    // So the sender knows it, and this is new.
    thread::sleep(on_the_way);
    for (id, name) in [(4, "b"), (5, "c"), (6, "a")] {
        offer(id, name);
        finish(phone.accept(), b"1");
    }
    wait_until("the end", || computer.transfers()[0]["state"] == "done");
    assert_eq!(computer.names(), ["a", "a 2", "b", "c"]);

    // The network was gone at that moment. All of a small file can be on its way by then, and the sender goes on.
    offer(7, "a");
    let call = phone.accept();
    cancel();
    drop(call);
    thread::sleep(on_the_way);
    offer(8, "c");
    assert!(phone.is_refused());
    thread::sleep(on_the_way);
    offer(9, "c");
    let mut call = phone.accept();
    // All of this one is here, so its sender hears nothing. It does when the next one is refused.
    call.write_all(b"1").expect("write");
    call.flush().expect("flush");
    wait_until("its content", || computer.transfers()[0]["bytesDone"] == 1);
    cancel();
    thread::sleep(on_the_way);
    offer(10, "b");
    assert!(phone.is_refused());
    thread::sleep(on_the_way);
    offer(11, "b");
    finish(phone.accept(), b"1");
    wait_until("the file", || computer.has("b 2"));
}

/// An empty file has no connection. So its sender would never hear that it was refused, and call it sent.
#[test]
fn an_empty_file_comes_also_after_a_cancel() {
    let computer = Computer::start(&[]);
    let phone = computer.device(0);
    let offer = |id, size, name: &str| {
        let body = json!({ "filename": name, "numberOfFiles": 3, "totalPayloadSize": 2 });
        phone.offer_as(id, size, body);
    };
    offer(1, 1, "one");
    finish(phone.accept(), b"1");
    wait_until("the first file", || computer.names() == ["one"]);
    computer.cancel(&computer.transfers()[0]["id"]);
    offer(2, 0, "empty");
    // One that the cancelled job still has on the way stays out.
    offer(3, 1, "late");
    assert!(phone.is_refused());
    for (id, name) in [(4, "one"), (5, "cloud")] {
        offer(id, 1, name);
        finish(phone.accept(), b"1");
    }
    wait_until("the end", || computer.transfers()[0]["state"] == "done");
    assert_eq!(computer.names(), ["cloud", "empty", "one", "one 2"]);
    assert_eq!(computer.transfers().len(), 2);
}

/// They are sent once more in the same order, which is always welcome.
#[test]
fn an_empty_first_file_brings_the_others_after_a_cancel() {
    let computer = Computer::start(&[]);
    let phone = computer.device(0);
    let offer = |id, size, name: &str| {
        let body = json!({ "filename": name, "numberOfFiles": 3, "totalPayloadSize": 2 });
        phone.offer_as(id, size, body);
    };
    offer(1, 0, "empty");
    wait_until("the empty file", || computer.names() == ["empty"]);
    computer.cancel(&computer.transfers()[0]["id"]);
    offer(2, 0, "empty");
    for (id, name) in [(3, "one"), (4, "cloud")] {
        offer(id, 1, name);
        finish(phone.accept(), b"1");
    }
    wait_until("the end", || computer.transfers()[0]["state"] == "done");
    assert_eq!(computer.names(), ["cloud", "empty", "empty 2", "one"]);
}

/// The sender still fetches the next file from a cloud drive, for longer than it may be silent.
#[test]
fn a_slow_file_does_not_come_after_a_cancel() {
    let computer = Computer::start(&[LONGER_LIMIT]);
    let phone = computer.device(0);
    phone.offer_as(1, -1, one_of(2, "a"));
    finish(phone.accept(), b"1");
    wait_until("the first file", || computer.names() == ["a"]);
    // It has its name a moment before it counts as here.
    wait_until("its end", || computer.transfers()[0]["filesDone"] == 1);
    computer.cancel(&computer.transfers()[0]["id"]);
    thread::sleep(Duration::from_millis(5600));
    phone.offer_as(2, 1, one_of(2, "cloud"));
    assert!(phone.is_refused());
    assert_eq!(computer.names(), ["a"]);
}

#[test]
fn a_cancel_counts_also_for_files_that_were_added_later() {
    let computer = Computer::start(&[]);
    let mut phone = computer.device(0);
    let say = |phone: &Device, files: u64| {
        let more = json!({ "numberOfFiles": files, "totalPayloadSize": files });
        phone.send(packet::TYPE_SHARE_UPDATE, more, None);
    };
    // The last time some more are added after the cancel.
    for (id, files, in_all) in [(1, 1, 3), (3, 2, 3), (5, 2, 4)] {
        phone.offer_as(id, 1, one_of(files, "a"));
        let call = phone.accept();
        say(&phone, 3);
        wait_until("the news", || computer.transfers()[0]["files"] == 3);
        finish(call, b"1");
        wait_until("the first file", || {
            computer.transfers()[0]["filesDone"] == 1
        });
        phone.hang_up();
        computer.cancel(&computer.transfers()[0]["id"]);
        phone.peer.connect_again(&computer.daemon);
        if in_all > 3 {
            say(&phone, in_all);
        }
        phone.offer_as(id + 1, 1, one_of(in_all, "b"));
        assert!(phone.is_refused());
    }
    assert_eq!(computer.names(), ["a", "a 2", "a 3"]);
}

/// Or it waits for half a minute, and then blames a firewall.
#[test]
fn a_sender_hears_after_a_break_that_its_file_was_cancelled() {
    let computer = Computer::start(&[]);
    let mut phone = computer.device(0);
    // The last file, and one with others behind it.
    for (id, files) in [(1, 1), (2, 3)] {
        phone.offer_as(id, 1, one_of(files, "a"));
        let call = phone.accept_tcp();
        phone.hang_up();
        computer.cancel(&computer.transfers()[0]["id"]);
        assert!(is_closed(&mut { call }));
        phone.peer.connect_again(&computer.daemon);
        let mut again = one_of(files, "a");
        again["again"] = json!(true);
        phone.offer_as(id, 1, again);
        assert!(phone.is_refused());
    }
    assert!(computer.names().is_empty());
}

#[test]
fn a_slow_file_joins_those_before_it() {
    let computer = Computer::start(&[("DESKWEAVE_FILES_BATCH_GAP_MS", "300")]);
    let phone = computer.device(0);
    for (id, name) in [(1, "a"), (2, "cloud"), (3, "b")] {
        phone.offer_as(id, 1, one_of(3, name));
        finish(phone.accept(), b"1");
        wait_until("the file", || computer.has(name));
        let state = if name == "b" { "done" } else { "failed" };
        computer.wait_for(state); // nothing came for a while
    }
    let transfers = computer.transfers();
    assert_eq!(transfers.len(), 1);
    assert_eq!(transfers[0]["filesDone"], 3);

    // Once more is another transfer.
    phone.offer_as(4, 1, one_of(3, "a"));
    finish(phone.accept(), b"1");
    wait_until("the file", || computer.has("a 2"));
    assert_eq!(computer.transfers().len(), 2);
}

/// A computer that does not want a file calls and hangs up.
#[test]
fn a_file_that_is_refused_ends_the_transfer_at_once() {
    let computer = Computer::sending(&[]);
    let phone = computer.device(0);
    let paths = ["a", "b"].map(|name| computer.file(name, b"1"));
    let start = Instant::now();
    let transfer = computer.send(&phone.peer.id, &paths);
    let port = phone.share_number(0).payload_port().expect("a port");
    drop(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("connect"));
    let error = computer.wait_for_failure(transfer);
    assert!(
        error.starts_with("'a': the device did not take the file"),
        "{error}"
    );
    assert!(start.elapsed() < Duration::from_secs(9), "it waited");
    assert_eq!(phone.shares().len(), 1);
}

#[test]
fn transfers_to_one_device_wait_for_each_other() {
    // The limit for files that a device announced says nothing about ours.
    let computer = Computer::sending(&[("DESKWEAVE_FILES_BATCH_GAP_MS", "100")]);
    let phone = computer.device(0);
    let other = computer.device(1);
    let long = computer.long_file();
    let first = computer.send(&phone.peer.id, &[&long]);
    let mut stream = phone.fetch(&phone.share_number(0));
    let small = |n: usize| computer.file(&format!("{n}"), &some_bytes(n));
    let waiting: Vec<u64> = (1..=16)
        .map(|n| computer.send(&phone.peer.id, &[&small(n)]))
        .collect();
    let args = json!({ "id": phone.peer.id, "paths": [long] });
    let refusal = computer.refuses_to_send(args);
    assert_eq!(refusal, "16 transfers to this device wait already");
    computer.send(&other.peer.id, &[&small(17)]);
    assert!(other.fetch(&other.share_number(0)).rest().1);
    thread::sleep(Duration::from_millis(300));
    let states = waiting.iter().map(|id| computer.transfer(*id));
    assert!(states.clone().all(|t| t["state"] == "waiting"));

    computer.cancel(waiting[0]);
    computer.cancel(first);
    assert!(stream.is_broken_off());
    for (n, share) in (2..=16).zip(1..) {
        assert!(phone.fetch(&phone.share_number(share)).rest() == (some_bytes(n), true));
    }
    computer.wait_for_the_end(waiting[15]);
    assert_eq!(computer.transfer(waiting[0])["state"], "cancelled");
}

#[cfg(target_os = "linux")]
#[test]
fn file_managers_get_an_entry_for_each_paired_device() {
    let bin = tempfile::tempdir().expect("tempdir");
    let nautilus = bin.path().join("nautilus");
    fs::write(&nautilus, "").expect("write");
    fs::write(bin.path().join("nemo"), "not a program").expect("write");
    fs::set_permissions(&nautilus, fs::Permissions::from_mode(0o755)).expect("chmod");
    let computer = Computer::sending(&[("PATH", &bin.path().to_string_lossy())]);
    let tmp = computer.daemon.tmp.path();
    let scripts = tmp.join(".local/share/nautilus/scripts");
    fs::create_dir_all(&scripts).expect("mkdir");
    fs::write(scripts.join("mine"), "").expect("write");
    // An older version made this one.
    let old = scripts.join("Send to Phone (Deskweave)");
    fs::write(old, "#!/bin/sh\n# Made by Deskweave\n").expect("write");
    let entry = "Send to Phone (Weave)";
    let have = |expected: &[&str]| {
        wait_until("the entries", || names_in(&scripts) == expected);
    };

    let mut phone = computer.device(0);
    have(&[entry, "mine"]);
    computer.file("a\nb", b"content");
    let script = output(
        Command::new(scripts.join(entry))
            .arg("a\nb")
            .current_dir(tmp)
            .env("DESKWEAVE_RUNTIME_DIR", &computer.daemon.runtime_dir),
    );
    assert!(script.status.success(), "{script:?}");
    let share = phone.share_number(0);
    assert_eq!(share.body["filename"], "a\nb");
    assert!(phone.fetch(&share).rest() == (b"content".to_vec(), true));
    assert!(!tmp.join(".local/share/nemo").exists() && !tmp.join(".config").exists());

    let id = &phone.peer.id;
    computer.daemon.choose("deny", id, &["files-send"]);
    // At once: the answer comes when they are gone.
    assert_eq!(names_in(&scripts), ["mine"]);
    phone.choose("allow", &["files-send"]);
    have(&[entry, "mine"]);
    computer.cli(&["unpair", &phone.peer.id]);
    have(&["mine"]);

    let id = "1".repeat(32);
    let old = RawLinkPeer::connect_and_pair(&computer.daemon, &id, "Old");
    have(&["Send to Old (Weave)", "mine"]);
    let key = (old.cert_der.clone(), old.key_der.clone_key());
    drop(old);
    let same = "00".to_owned() + &"2".repeat(30);
    let _same = RawLinkPeer::connect_and_pair(&computer.daemon, &same, "Old");
    let label = |id: &str| format!("Send to Old {id} (Weave)");
    have(&[&label(&same), &label(&id), "mine"]);
    let script = fs::read_to_string(scripts.join(label(&id)));
    assert!(script.expect("read").contains(&format!("--no-wait {id} ")));
    computer.cli(&["unpair", &same]);
    thread::sleep(Duration::from_millis(600));
    let _renamed = RawLinkPeer::connect(&computer.daemon, &id, "New", common::capabilities(), key);
    have(&["Send to New (Weave)", "mine"]);
    let args = json!({ "id": id, "label": "Mine" });
    assert!(computer.daemon.ipc_call("device", args).ok);
    have(&["Send to Mine (Weave)", "mine"]);
}

/// A slow connection is fine, a silent one is not.
#[test]
fn only_silence_ends_sending() {
    let computer = Computer::sending(&[SHORT_LIMIT]);
    let phone = computer.device(0);
    let long = computer.long_file();
    let id = computer.send(&phone.peer.id, &[&long]);
    let mut stream = phone.fetch(&phone.share_number(0));
    for _ in 0..16 {
        thread::sleep(Duration::from_millis(200)); // longer than the limit, all together
        stream.read(4 << 20);
    }
    assert!(stream.rest() == (Vec::new(), true));
    computer.wait_for_the_end(id);

    let id = computer.send(&phone.peer.id, &[&long]);
    let mut stream = phone.fetch(&phone.share_number(1));
    stream.read(1000);
    let error = computer.wait_for_failure(id);
    assert_eq!(error, "'long': the device does not answer");
    assert!(stream.is_broken_off());

    let id = computer.send(&phone.peer.id, &[&long]);
    let error = computer.wait_for_failure(id);
    let expected =
        "the device did not fetch the file. A firewall on this computer may block deskweaved.";
    assert!(error.contains(expected), "{error}");
    let shown = computer.cli(&["files"]);
    assert!(shown.contains(expected), "{shown}");
}

/// A phone waits 1 s for the next packet when a file has ended, and this disk is slower.
#[test]
fn the_next_file_is_ready_before_one_ends() {
    let gate = Gate::new();
    let computer = Computer::sending(&[
        ("DESKWEAVE_DISK_DELAY_MS", "1500"),
        ("DESKWEAVE_DISK_GATE", gate.path().to_str().expect("a path")),
    ]);
    let phone = computer.device(0);
    let paths = ["a", "b", "c"].map(|name| computer.file(name, name.as_bytes()));
    gate.close();
    thread::scope(|scope| {
        let accepted = scope.spawn(|| computer.send(&phone.peer.id, &paths));
        gate.wait();
        assert!(computer.daemon.ipc_call("status", json!({})).ok);
        assert!(!accepted.is_finished(), "the disk still waits");
        gate.open();
        accepted.join().expect("a transfer");
    });
    for (n, content) in [b"a", b"b", b"c"].into_iter().enumerate() {
        let share = phone.share_number(n);
        let mut stream = phone.fetch(&share);
        assert!(stream.rest() == (content.to_vec(), true));
        if n < 2 {
            thread::sleep(Duration::from_millis(500));
            assert_eq!(phone.shares().len(), n + 2, "the phone has given up");
        }
    }
    computer.wait_for("done");
}

/// Two programs of our own that may send files to each other.
fn two_computers(env: &[(&'static str, &str)]) -> [DaemonGuard; 2] {
    two_different_computers(env, env)
}

fn two_different_computers(
    first: &[(&'static str, &str)],
    second: &[(&'static str, &str)],
) -> [DaemonGuard; 2] {
    let (ports, udp) = (free_ports(4), free_ports(2));
    let start = |env: &[(&'static str, &str)], udp_port: u16, target: u16| {
        DaemonGuard::start(DaemonOptions {
            env: env.iter().map(|(k, v)| (*k, (*v).to_owned())).collect(),
            udp_port: udp_port.to_string(),
            discovery_targets: format!("127.0.0.1:{target}"),
            ..options(ports, 4)
        })
    };
    let a = start(first, udp, udp + 1);
    let b = start(second, udp + 1, udp);
    let sees = |x: &DaemonGuard, y: &DaemonGuard, key: &str, value: Value| {
        wait_until(key, || {
            x.find_device(&y.device_id).is_some_and(|d| d[key] == value)
        });
    };
    sees(&a, &b, "connected", json!(true));
    sees(&b, &a, "connected", json!(true));
    common::pair_by_number(&a, &b);
    // Each change ends the link, and they connect again by themselves.
    a.choose("allow", &b.device_id, &["files"]);
    b.choose("allow", &a.device_id, &["files"]);
    for (from, to) in [(&a, &b), (&b, &a)] {
        wait_until("a link with the new lists", || {
            let args = ["send", &to.device_id, "https://example.org/"];
            from.run_cli(&args).status.success()
        });
    }
    [a, b]
}

/// In both directions at once.
#[test]
fn two_computers_send_to_each_other() {
    let [a, b] = two_computers(&[]);
    let exchange = |from: &DaemonGuard, to: &DaemonGuard, len: usize| {
        let paths = ["one", "empty", "two"].map(|name| from.tmp.path().join(name));
        let contents = [some_bytes(len), Vec::new(), some_bytes(len / 3)];
        for (path, content) in paths.iter().zip(&contents) {
            fs::write(path, content).expect("write");
        }
        let paths = paths.each_ref().map(|p| p.to_str().expect("utf-8"));
        let out = from.run_cli(&[&["send", &to.device_id][..], &paths].concat());
        assert!(out.status.success(), "{out:?}");
        let arrived = |name| fs::read(to.tmp.path().join("Downloads").join(name)).ok();
        wait_until("all files", || {
            names_in(&to.tmp.path().join("Downloads")) == ["empty", "one", "two"]
        });
        for (name, content) in ["one", "empty", "two"].into_iter().zip(contents) {
            assert!(arrived(name) == Some(content), "{name}");
        }
    };
    thread::scope(|scope| {
        scope.spawn(|| exchange(&a, &b, 20_000_000));
        scope.spawn(|| exchange(&b, &a, 30_000_000));
    });
}

/// While the third one is opened, the link is replaced. Nobody knows if the second one has arrived.
#[test]
fn a_link_that_is_replaced_between_two_empty_files_ends_the_transfer() {
    let computer = Computer::sending(&[("DESKWEAVE_DISK_DELAY_MS", "1500")]);
    let mut phone = computer.phone(0);
    let paths = ["e", "f", "g"].map(|name| computer.file(name, b""));
    let transfer = computer.send(&phone.peer.id, &paths);
    phone.share_number(0);
    phone.peer.connect_again(&computer.daemon);
    let error = computer.wait_for_failure(transfer);
    assert_eq!(error, "'f': device is not connected");
    assert!(phone.shares().is_empty());
}

/// Their link ends again and again, and comes back by itself.
#[test]
fn all_files_arrive_although_the_link_breaks() {
    let slow = [("DESKWEAVE_DISK_DELAY_MS", "60")];
    let [a, b] = two_different_computers(&[], &slow);
    let files = |daemon: &DaemonGuard| {
        let answer = daemon.ipc_call("files", json!({})).result.expect("files");
        let transfers = answer["transfers"].as_array().expect("transfers");
        let files = transfers.iter().filter(|t| t["kind"] == "file");
        files.cloned().collect::<Vec<_>>()
    };
    // Each name is there twice, with another content of the same size.
    let paths: Vec<_> = (0..12)
        .map(|n| {
            let folder = a.tmp.path().join(format!("{}", n % 2));
            fs::create_dir_all(&folder).expect("mkdir");
            let path = folder.join(format!("{:02}", n / 2));
            fs::write(&path, format!("{n:02}")).expect("write");
            path.to_str().expect("utf-8").to_owned()
        })
        .collect();
    let args = json!({ "id": b.device_id, "paths": paths });
    assert!(a.ipc_call("send", args).ok);
    wait_until("the first file", || {
        files(&b).first().is_some_and(|t| t["filesDone"] != 0)
    });
    let mut breaks = 0;
    let deadline = Instant::now() + Duration::from_secs(60);
    while files(&a)[0]["state"] == "running" {
        assert!(Instant::now() < deadline, "{:?}", files(&a));
        // From both sides, each time with a right that nobody needs here.
        let (one, other) = [(&a, &b), (&b, &a)][breaks % 2];
        let verb = ["allow", "deny"][breaks / 2 % 2];
        let right = ["files-receive", "files-send"][breaks % 2];
        one.choose(verb, &other.device_id, &[right]);
        breaks += 1;
        thread::sleep(Duration::from_millis(100 * (breaks as u64 % 7)));
    }
    assert!(breaks > 3, "too fast: {breaks}");
    wait_until("the end", || {
        files(&b).iter().all(|t| t["state"] != "running")
    });
    for (name, transfers) in [("a", files(&a)), ("b", files(&b))] {
        assert_eq!(transfers.len(), 1, "{name}: {transfers:?}");
        assert_eq!(transfers[0]["state"], "done", "{name}: {transfers:?}");
        assert_eq!(transfers[0]["filesDone"], 12);
    }
    let downloads = b.tmp.path().join("Downloads");
    assert_eq!(names_in(&downloads).len(), 12);
    for n in 0..6 {
        for (name, content) in [(format!("{n:02}"), 2 * n), (format!("{n:02} 2"), 2 * n + 1)] {
            let there = fs::read_to_string(downloads.join(&name)).expect("read");
            assert_eq!(there, format!("{content:02}"), "{name}");
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn sending_needs_little_memory_and_no_lasting_thread() {
    let computer = Computer::sending(&[]);
    let phone = computer.device(0);
    let status = |key: &str| proc_status(&computer, key);
    wait_until("one thread", || status("Threads:") == 1);
    let idle = status("RssAnon:");
    let id = computer.send(&phone.peer.id, &[&computer.long_file()]);
    let mut stream = phone.fetch(&phone.share_number(0));
    for _ in 0..60 {
        stream.read(1 << 20);
        assert!(status("Threads:") <= 4); // as above, when receiving
    }
    let more = status("RssAnon:").saturating_sub(idle);
    assert!(more <= 2048, "{more} KiB more");
    assert!(stream.rest().1);
    computer.wait_for_the_end(id);
    wait_until("one thread again", || status("Threads:") == 1);

    let paths: Vec<_> = (0..300)
        .map(|n| computer.file(&format!("{n}"), format!("{n}").as_bytes()))
        .collect();
    let id = computer.send(&phone.peer.id, &paths);
    for n in 0..300 {
        let content = phone.fetch(&phone.share_number(n + 1)).rest();
        assert!(content == (format!("{n}").into_bytes(), true));
    }
    wait_until("the end", || computer.transfer(id)["filesDone"] == 300);
    let more = status("RssAnon:").saturating_sub(idle);
    assert!(more <= 2048, "{more} KiB more");

    let paths = vec!["/a path that is long enough to fill the memory a little, please"; 10_000];
    let args = json!({ "id": "0".repeat(32), "paths": paths });
    let before = status("RssAnon:");
    assert!(!computer.daemon.ipc_call("send", args).ok);
    wait_until("the memory of the request", || {
        status("RssAnon:") < before + 512
    });
}

/// Checking the files takes long, and meanwhile the user changes their mind.
#[test]
fn what_is_checked_before_a_slow_disk_is_checked_again_after_it() {
    let gate = Gate::new();
    let path = gate.path();
    let computer = Computer::sending(&[("DESKWEAVE_DISK_GATE", path.to_str().expect("a path"))]);
    let mut phone = computer.device(0);
    let id = phone.peer.id.clone();
    let path = computer.file("a", b"1");
    let refusal_after = |args: &[&str]| {
        gate.close();
        thread::scope(|scope| {
            let send = scope.spawn(|| {
                let url = "https://example.org/";
                computer.refuses_to_send(json!({ "id": id, "paths": [path], "urls": [url] }))
            });
            gate.wait();
            computer.cli(args);
            gate.open();
            send.join().expect("a refusal")
        })
    };
    let refusal = refusal_after(&["deny", &id, "files-send"]);
    assert!(refusal.contains("may not get files"), "{refusal}");
    phone.choose("allow", &["files-send"]);
    assert_eq!(refusal_after(&["unpair", &id]), "not paired");
    assert!(phone.shares().is_empty());
}

/// It is not the firewall, and a file that waits for such a place still arrives.
#[cfg(target_os = "linux")]
#[test]
fn a_device_waits_while_the_system_has_no_files_left() {
    let computer = Computer::sending(&[LONGER_LIMIT]);
    let phone = computer.device(0);
    let path = computer.file("a", b"1");
    let id = computer.send(&phone.peer.id, &[&path]);
    let share = phone.share_number(0);
    let was = computer.daemon.allow_open_files(3);
    let mut incoming = phone.fetch(&share);
    thread::sleep(Duration::from_millis(500));
    computer.daemon.allow_open_files(was);
    assert_eq!(incoming.rest(), (b"1".to_vec(), true));
    computer.wait_for_the_end(id);

    let id = computer.send(&phone.peer.id, &[&path]);
    let share = phone.share_number(1);
    let was = computer.daemon.allow_open_files(3);
    let _incoming = phone.fetch(&share);
    // Until then it could not answer a question either, so this looks into its log.
    let gives_up = "failed: this computer has too many files open at once";
    wait_until("it gives up", || {
        computer.daemon.stderr_text().contains(gives_up)
    });
    computer.daemon.allow_open_files(was);
    let error = computer.wait_for_failure(id);
    assert_eq!(error, "'a': this computer has too many files open at once");
}

/// `send && rm` must not delete a file that did not arrive.
#[test]
fn the_command_fails_if_a_file_was_not_sent() {
    let computer = Computer::sending(&[LONGER_LIMIT]);
    let mut phone = computer.device(0);
    // Windows has no such name.
    let path = computer.file(["a\u{1b}[31m", "a"][usize::from(cfg!(windows))], b"1");
    let start = |n: usize| {
        let command = spawn(
            Command::new(env!("CARGO_BIN_EXE_deskweave"))
                .args(["send", "Phone", &path])
                .env("DESKWEAVE_RUNTIME_DIR", &computer.daemon.runtime_dir)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped()),
        );
        phone.share_number(n);
        command
    };
    let fails_with = |command: std::process::Child, error: &str| {
        let out = command.wait_with_output().expect("wait");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(error) && !stderr.contains('\u{1b}'),
            "{stderr:?}"
        );
        assert_eq!(out.status.code(), Some(1));
    };
    fails_with(start(0), "the device did not fetch the file");
    assert!(!computer.cli(&["files"]).contains('\u{1b}'));

    let command = start(1);
    computer.cli(&["files", "cancel", "2"]);
    fails_with(command, "it was cancelled");

    let command = start(2);
    let deny = json!({ "id": phone.peer.id, "features": ["files-send"] });
    let denied = computer.daemon.ipc_call("deny", deny).result;
    assert_eq!(denied.expect("denied")["warningWhy"], "broken_off");
    fails_with(command, "not listed any more");

    phone.choose("allow", &["files-send"]);
    let missing = computer.cli_fails(&["send", "Phone", "/missing\u{1b}[31m"]);
    let error = ["No such file", "error: "][usize::from(cfg!(windows))];
    assert!(
        missing.contains(error) && !missing.contains('\u{1b}'),
        "{missing:?}"
    );
}

/// And it says so once, however many devices there are.
#[test]
fn a_pause_ends_what_is_on_its_way() {
    let computer = Computer::sending(&[]);
    let (one, two) = (computer.device(0), computer.device(1));
    one.announce("a", 1000);
    let _arriving = one.accept();
    wait_until("a partial file", || !computer.names().is_empty());
    let long = computer.long_file();
    let mut streams = Vec::new();
    for device in [&one, &two] {
        computer.send(&device.peer.id, &[&long]);
        let mut stream = device.fetch(&device.share_number(0));
        stream.read(1000);
        streams.push(stream);
    }
    let answer = computer.daemon.ipc_call("pause", json!({ "on": true }));
    let expected = json!({
        "paused": true,
        "warning": "files were on their way; they may not arrive",
        "warningWhy": "broken_off",
    });
    assert_eq!(answer.result, Some(expected));
    assert!(computer.names().is_empty(), "no partial file");
    assert!(streams.iter_mut().all(|s| s.is_broken_off()));
}

/// Taking `files-send` away waits up to 2 s for a slow disk, and only one change is made at a time.
#[test]
fn a_pause_does_not_wait_for_another_change() {
    let gate = Gate::new();
    let path = gate.path();
    let computer = Computer::sending(&[("DESKWEAVE_DISK_GATE", path.to_str().expect("a path"))]);
    let phone = computer.device(0);
    let id = &phone.peer.id;
    let path = computer.file("a", b"1");
    let daemon = &computer.daemon;
    let call = |cmd: &str, args: Value| daemon.ipc_call(cmd, args);
    let files = json!({ "id": id, "features": ["files-send"] });
    // The first change gives up after 2 s. A slow computer can be too late to see it, but not each time.
    let is_first = (0..5).any(|_| {
        gate.close();
        let is_first = thread::scope(|scope| {
            scope.spawn(|| call("send", json!({ "id": id, "paths": [path] })));
            gate.wait();
            let deny = scope.spawn(|| call("deny", files.clone()));
            wait_until("the first change", || {
                let device = daemon.find_device(id).expect("device");
                device["features"]["files-send"] != "on"
            });
            scope.spawn(|| call("pause", json!({ "on": true })));
            wait_until("the pause", || {
                call("status", json!({})).result.expect("status")["paused"] == true
            });
            // If the pause had waited for it, its answer is here by now.
            thread::sleep(Duration::from_millis(200));
            let is_first = !deny.is_finished();
            gate.open();
            is_first
        });
        assert!(call("pause", json!({ "on": false })).ok);
        assert!(call("allow", files.clone()).ok);
        is_first
    });
    assert!(is_first, "the pause waited");
}

/// The other direction changes nothing for a file that moves.
#[test]
fn sending_goes_on_without_receiving() {
    let computer = Computer::sending(&[]);
    let phone = computer.device(0);
    let id = computer.send(&phone.peer.id, &[&computer.long_file()]);
    let mut stream = phone.fetch(&phone.share_number(0));
    stream.read(1000);
    let deny = ["deny", &phone.peer.id, "files-receive"];
    let out = computer.daemon.run_cli(&deny);
    let says = String::from_utf8([out.stdout, out.stderr].concat()).expect("text");
    let expected = [
        "Phone may no longer:\n  files-receive\nIt may still use: files (without files-receive)",
        "warning: files were on their way",
    ];
    assert!(expected.iter().all(|part| says.contains(part)), "{says}");
    assert_eq!(computer.transfer(id)["state"], "running");
    assert!(stream.rest().1);
    computer.wait_for_the_end(id);
}

/// `XDG_DATA_HOME` and `XDG_CONFIG_HOME` move the entries.
#[cfg(target_os = "linux")]
#[test]
fn entries_go_where_the_desktop_keeps_its_files() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let path = |name: &str| tmp.path().join(name).to_string_lossy().into_owned();
    for name in ["nautilus", "caja"] {
        fs::write(path(name), "").expect("write");
        fs::set_permissions(path(name), fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let (data, config) = (path("data"), path("config"));
    let computer = Computer::sending(&[
        ("PATH", &path("")),
        ("XDG_DATA_HOME", &data),
        ("XDG_CONFIG_HOME", &config),
    ]);
    let _phone = computer.device(0);
    for dir in [data + "/nautilus/scripts", config + "/caja/scripts"] {
        wait_until("the entry", || {
            names_in(Path::new(&dir)) == ["Send to Phone (Weave)"]
        });
    }
}

/// A firewall is named only if nobody took the connection.
#[test]
fn a_firewall_is_not_blamed_for_a_connection_that_came_about() {
    let computer = Computer::sending(&[]);
    let phone = computer.device(0);
    phone.announce("a", 5);
    let (cert, key) = make_cert_with_cn(&phone.peer.id);
    drop(phone.accept_as(cert, key));
    let received = computer.wait_for("failed");
    phone.announce("b", 5);
    drop(phone.accept_tcp());
    wait_until("both failed", || {
        let transfers = computer.transfers();
        transfers.len() == 2 && transfers.iter().all(|t| t["state"] == "failed")
    });
    let id = computer.send(&phone.peer.id, &[&computer.file("c", b"1")]);
    let (cert, key) = make_cert_with_cn(&phone.peer.id);
    let ck = matching_ck(cert, key);
    let _ = phone.fetch_as(&phone.share_number(0), ck).rest();
    computer.wait_for_failure(id);
    // Accepted, but silent: the firewall let it through.
    let id = computer.send(&phone.peer.id, &[&computer.file("d", b"1")]);
    let port = phone.share_number(1).payload_port().expect("a port");
    let _silent = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("connect");
    let silent = computer.wait_for_failure(id);
    for t in computer.transfers().iter().chain([&received]) {
        let error = t["error"].as_str().expect("an error");
        assert!(!error.contains("firewall"), "{error}");
    }
    assert!(!silent.contains("firewall"), "{silent}");
}

#[test]
fn a_folder_arrives_complete_or_not_at_all() {
    let computer = Computer::start(&[LONGER_LIMIT]);
    let other = computer.device(0);
    let long = some_bytes(600_000);
    let whole = [
        file(".hidden", b"", 1_600_000_000_000),
        folder("a:b"),
        file("long", &long, 0),
        folder("empty"),
        b"UU".to_vec(),
        file("last", b"123", 0),
        b"E".to_vec(),
    ]
    .concat();
    // The size says nothing: only the records do.
    for (n, size) in [-1, 5, i64::MAX].into_iter().enumerate() {
        let said = json!({ "entries": 5, "bytes": 600_003, "totalPayloadSize": 600_003 });
        other.announce_folder("../v1.2", said, size);
        finish(other.accept(), &whole);
        wait_until("the folder", || computer.transfers().len() == n + 1);
        let done = computer.wait_for("done");
        let name = ["v1.2", "v1.2 2", "v1.2 3"][n];
        let path = computer.downloads().join(name);
        assert_eq!(
            done["received"],
            json!([{ "path": path, "bytes": 600_003, "sizeUnknown": false, "isFolder": true }])
        );
        // Its name says nothing: it has a dot.
        let shown = computer.cli(&["files"]);
        assert!(shown.contains("folder, 600003 of 600003 bytes"), "{shown}");
        assert!(shown.contains(&format!("{name}  (folder)")), "{shown}");
        assert!(!shown.contains("files,"), "{shown}");
        assert_eq!(
            (
                &done["files"],
                &done["bytes"],
                &done["bytesDone"],
                &done["skipped"]
            ),
            (&json!(1), &json!(600_003), &json!(600_003), &json!(0))
        );
        assert_eq!(names_in(&path), [".hidden", "a_b", "last"]);
        assert_eq!(names_in(&path.join("a_b")), ["empty", "long"]);
        assert!(computer.content(&format!("{name}/a_b/long")) == long);
        assert_eq!(modified(path.join(".hidden")), 1_600_000_000_000);
        #[cfg(target_os = "macos")]
        for deep in ["a_b/long", "a_b", ""] {
            let deep = path.join(deep);
            let mark = ["-p", "com.apple.quarantine"];
            common::done(Command::new("xattr").args(mark).arg(&deep));
        }
    }

    // Only what is in a folder may be hidden, not the folder. And empty files have no bytes to count.
    other.announce_folder(".git", json!({ "entries": 1, "totalPayloadSize": 0 }), -1);
    let empty = [file("a", b"", 0), b"E".to_vec()].concat();
    finish(other.accept(), &empty);
    wait_until("it", || computer.has("_git"));
    let done = computer.wait_for("done");
    let counts = (&done["bytes"], &done["bytesDone"], &done["filesDone"]);
    assert_eq!(counts, (&json!(0), &json!(0), &json!(1)));

    let before = computer.names();
    let failed = |stream: Tls, error: &str| {
        let known = computer.transfers().len();
        drop(stream);
        wait_until("one more has failed", || {
            let transfers = computer.transfers();
            transfers.len() == known && transfers[0]["state"] == "failed"
        });
        let failed = computer.wait_for("failed");
        let text = failed["error"].as_str().expect("an error");
        assert!(text.contains(error), "{text}");
        wait_until("nothing is left", || computer.names() == before);
        computer.cli(&["files"]);
    };
    let start = |content: &[u8]| {
        other.announce_folder("x", json!({}), -1);
        let mut stream = other.accept();
        stream.write_all(content).expect("send");
        stream.flush().expect("send");
        stream
    };
    // Broken off without a proper end: in the middle, before `E`, and after it.
    for len in [500_000, whole.len() - 1, whole.len()] {
        failed(start(&whole[..len]), "the folder is incomplete after");
    }
    // A proper end, but before `E`.
    let mut stream = start(&whole[..whole.len() - 1]);
    stream.conn.send_close_notify();
    stream.flush().expect("send the end");
    failed(stream, "the folder is incomplete after 600003 bytes");
    // Silence after `E`, though the connection stays.
    let _silent = start(&whole);
    let error = "the folder is incomplete after 600003 bytes";
    wait_until("silence", || computer.transfers()[0]["error"] == error);
    wait_until("nothing is left", || computer.names() == before);
    for wrong in [
        &b"EE"[..],
        b"U",
        b"X",
        &file("../x", b"", 0),
        &folder(".."),
        &folder("a/b"),
    ] {
        failed(start(wrong), "what came is not a folder");
    }
    failed(start(&folder("d").repeat(33)), "the folder is too big");
    other.announce_folder("x", json!({ "entries": 1_000_001 }), -1);
    failed(other.accept(), "the folder is too big");
    let log = computer.daemon.stderr_text();
    assert!(
        !log.contains("v1.2") && !log.contains("hidden"),
        "names are in the log"
    );
}

/// The proper end of the receiver means "saved": not one moment before the folder has its name.
#[test]
fn a_folder_is_there_before_the_sender_hears_of_it() {
    let computer = Computer::start(&[("DESKWEAVE_DISK_DELAY_MS", "300")]);
    let other = computer.device(0);
    other.announce_folder("Photos", json!({}), -1);
    let mut stream = other.accept();
    stream.write_all(&file("a", b"1", 0)).expect("send");
    stream.write_all(b"E").expect("send");
    stream.conn.send_close_notify();
    stream.flush().expect("send the end");
    // The bytes before it mean "still busy".
    stream.read_to_end(&mut Vec::new()).expect("a proper end");
    assert_eq!(computer.names(), ["Photos"]);
}

/// What the sender announces can be a lie. The check goes on while the folder comes.
#[test]
fn folders_that_would_fill_the_disk_are_refused() {
    let (bytes, files) = ((130_u64 << 20).to_string(), "10500".to_owned());
    let computer = Computer::start(&[
        ("DESKWEAVE_DISK_FREE_BYTES", &bytes),
        ("DESKWEAVE_DISK_FREE_FILES", &files),
        LONGER_LIMIT, // what came before the disk said no is read, and then it waits for more
    ]);
    let other = computer.device(0);
    let fails = || {
        let error = computer.wait_for("failed")["error"].clone();
        assert_eq!(error, "not enough free disk space");
        computer.wait_until_empty();
    };
    for (n, said) in [json!({ "entries": 501 }), json!({ "bytes": 31 << 20 })]
        .into_iter()
        .enumerate()
    {
        other.announce_folder("x", said, -1);
        assert!(is_closed(&mut other.accept().sock));
        wait_until("one more", || computer.transfers().len() == n + 1);
        fails();
    }
    other.announce_folder("x", json!({}), -1);
    let empty: Vec<u8> = (0..1500)
        .flat_map(|n| file(&n.to_string(), b"", 0))
        .collect();
    let mut stream = other.accept();
    let _ = stream.write_all(&empty);
    let _ = stream.flush();
    assert!(is_closed(&mut stream.sock));
    wait_until("one more", || computer.transfers().len() == 3);
    fails();
    other.announce_folder("x", json!({}), -1);
    let mut stream = other.accept();
    let mut content = file("long", b"", 0);
    let size = content.len() - 16;
    content[size..size + 8].copy_from_slice(&(1_u64 << 40).to_le_bytes());
    let _ = stream.write_all(&content);
    let block = some_bytes(1 << 20);
    let sent = (0..200)
        .take_while(|_| stream.write_all(&block).is_ok())
        .count();
    assert!(sent < 60, "{sent} MiB");
    wait_until("one more", || computer.transfers().len() == 4);
    fails();
}

/// Without a limit for one job this would take a minute, and the answer would have a warning.
#[test]
fn a_slow_disk_does_not_hold_up_the_end_of_a_folder() {
    let computer = Computer::sending(&[("DESKWEAVE_DISK_DELAY_MS", "10")]);
    let delay = Duration::from_millis(10);
    let mut other = computer.device(0);
    let id = other.peer.id.clone();
    let deny = |word: &str| {
        let args = json!({ "id": id, "features": [word] });
        let answer = computer.daemon.ipc_call("deny", args).result;
        let warning = &answer.expect("denied")["warning"];
        assert!(
            !warning.to_string().contains("the disk is slow"),
            "{warning}"
        );
    };
    other.announce_folder("x", json!({}), -1);
    let empty: Vec<u8> = (0..13_000)
        .flat_map(|n| file(&n.to_string(), b"", 0))
        .collect();
    let mut stream = other.accept();
    let start = Instant::now();
    stream.write_all(&empty).expect("send");
    stream.flush().expect("send");
    wait_until("a partial folder", || !computer.names().is_empty());
    answers_before(&computer, start + 13_000 * delay);
    deny("files-receive");
    assert!(computer.names().is_empty());
    other.peer.connect_again(&computer.daemon);

    // The same while it only counts.
    let many = many_files(&computer.daemon.tmp.path().join("many"), 5000, b"");
    let start = Instant::now();
    computer.send(&id, &[many]);
    let counts = computer.wait_for("running");
    assert_eq!(
        (&counts["name"], &counts["bytes"]),
        (&json!("many"), &Value::Null)
    );
    answers_before(&computer, start + 5000 * delay);
    deny("files-send");
    assert!(other.shares().is_empty());
}

impl Computer {
    /// A folder with so many files of 4 KiB in subfolders, and one link.
    fn folder(&self, name: &str, files: usize) -> String {
        make_folder(&self.daemon.tmp.path().join(name), files)
    }
}

fn make_folder(path: &Path, files: usize) -> String {
    fs::create_dir_all(path).expect("mkdir");
    for n in 0..files {
        let sub = path.join((n / 100).to_string());
        fs::create_dir_all(&sub).expect("mkdir");
        fs::write(sub.join(n.to_string()), some_bytes(4096)).expect("write");
    }
    symlink("/etc", path.join("link")).expect("link");
    path.to_str().expect("utf-8").to_owned()
}

#[test]
fn a_folder_is_one_item_of_a_batch() {
    let computer = Computer::sending(&[]);
    let other = computer.device(0);
    let photos = computer.folder("secret-photos", 150);
    let last = computer.file("last", b"12345");
    let id = computer.send(&other.peer.id, &[&photos, &last]);
    let share = other.share_number(0);
    assert_eq!(share.packet_type, "deskweave.files.folder");
    assert_eq!(share.payload_size, Some(-1));
    assert_eq!(
        json!(share.body),
        json!({
            "name": "secret-photos", "entries": 152, "bytes": 150 * 4096,
            "numberOfFiles": 2, "totalPayloadSize": 150 * 4096 + 5,
        })
    );
    let (content, ended) = other.fetch(&share).rest();
    let records = 150 * (1 + 2 + 16) + 2 * (1 + 2 + 1) + 2 + 1;
    let names: usize = (0..150).map(|n: usize| n.to_string().len()).sum();
    assert_eq!((content.len(), ended), (150 * 4096 + records + names, true));
    assert_eq!(content.last(), Some(&b'E'));
    let share = other.share_number(1);
    assert_eq!(share.body["filename"], "last");
    assert_eq!(share.body["totalPayloadSize"], 150 * 4096 + 5);
    assert_eq!(computer.transfer(id)["saving"], false, "it is saved");
    assert!(other.fetch(&share).rest() == (b"12345".to_vec(), true));
    computer.wait_for_the_end(id);
    let done = computer.transfer(id);
    assert_eq!(
        (
            &done["filesDone"],
            &done["bytesDone"],
            &done["bytes"],
            &done["skipped"]
        ),
        (
            &json!(2),
            &json!(150 * 4096 + 5),
            &json!(150 * 4096 + 5),
            &json!(1)
        )
    );
    assert!(computer.cli(&["files"]).contains("1 item was not sent"));
    assert!(!computer.daemon.stderr_text().contains("secret"));
}

#[test]
fn a_folder_that_is_broken_off_is_never_complete() {
    let computer = Computer::sending(&[]);
    let mut other = computer.device(0);
    let id = other.peer.id.clone();
    let long = computer.folder("long", 0);
    let zeros = fs::File::create(Path::new(&long).join("zeros")).expect("create");
    zeros.set_len(LONG).expect("set length");
    let start = |other: &Device| {
        let known = other.shares().len();
        let transfer = computer.send(&id, &[&long]);
        let mut stream = other.fetch(&other.share_number(known));
        stream.read(1000);
        (transfer, stream)
    };
    let (transfer, stream) = start(&other);
    drop(stream);
    let error = computer.wait_for_failure(transfer);
    assert!(error.contains("the device stopped it"), "{error}");

    let (transfer, mut stream) = start(&other);
    computer.cancel(transfer);
    assert!(stream.is_broken_off());

    let (transfer, mut stream) = start(&other);
    zeros.set_len(1000).expect("shrink");
    assert!(stream.is_broken_off());
    let error = computer.wait_for_failure(transfer);
    let zeros_at = Path::new("long").join("zeros");
    let expected = format!(
        "'{}': it became shorter while it was sent",
        zeros_at.display()
    );
    assert_eq!(error, expected);
    zeros.set_len(LONG).expect("set length");

    let (_, mut stream) = start(&other);
    computer.daemon.choose("deny", &id, &["files-send"]);
    assert!(stream.is_broken_off());
    other.choose("allow", &["files"]);

    let (_, mut stream) = start(&other);
    computer.cli(&["unpair", &id]);
    assert!(stream.is_broken_off());
}

/// 33 folders in each other: the user hears it before anything is sent.
#[test]
fn a_folder_that_is_too_big_is_not_sent() {
    let computer = Computer::sending(&[]);
    let other = computer.device(0);
    let deep = computer.daemon.tmp.path().join("deep");
    fs::create_dir_all(deep.join(["d"; 33].join("/"))).expect("mkdir");
    let good = computer.file("good", b"1");
    let id = computer.send(&other.peer.id, &[good, deep.display().to_string()]);
    let error = computer.wait_for_failure(id);
    assert!(error.contains("the folder is too big"), "{error}");
    assert!(other.shares().is_empty());
}

/// It asks again when the turn of the folder comes.
#[test]
fn a_device_that_does_not_know_folders_any_more() {
    let computer = Computer::sending(&[]);
    let mut other = computer.device(0);
    let id = other.peer.id.clone();
    let (long, photos) = (computer.long_file(), computer.folder("photos", 3));
    computer.send(&id, &[&long]);
    let mut stream = other.fetch(&other.share_number(0));
    stream.read(1000);
    let waits = computer.send(&id, &[&photos]);
    let takes = || computer.daemon.find_device(&id).expect("listed")["takesFolders"].clone();
    assert_eq!(takes(), true);
    other
        .peer
        .lists
        .incoming
        .retain(|t| *t != packet::TYPE_FOLDER);
    other.peer.connect_again(&computer.daemon);
    assert!(stream.rest().1);
    let error = computer.wait_for_failure(waits);
    assert_eq!(error, "'photos': Phone cannot take folders");
    assert_eq!(takes(), false);
    assert!(other.shares().is_empty());
    // Files still go.
    let small = computer.file("small", b"1");
    computer.send(&id, &[&small]);
    assert!(other.fetch(&other.share_number(0)).rest() == (b"1".to_vec(), true));
}

/// A slow stick there needs longer than the limit of 1.5 s until something more fits into the
/// connection. More than its buffers hold has to be on the way for that.
#[test]
fn a_blocked_folder_may_take_longer_than_a_file() {
    let computer = Computer::sending(&[SHORT_LIMIT, ("DESKWEAVE_FILES_FOLDER_WAIT_MS", "5000")]);
    let other = computer.device(0);
    let photos = computer.folder("photos", 8000);
    let id = computer.send(&other.peer.id, &[&photos, &photos]);
    let mut stream = other.fetch(&other.share_number(0));
    stream.read(1000);
    thread::sleep(Duration::from_millis(3000));
    let mut rest = Vec::new();
    stream.0.read_to_end(&mut rest).expect("it has given up");
    // All of it is there, but not saved yet: nothing else comes, and it can be seen.
    thread::sleep(Duration::from_millis(3000));
    assert_eq!(other.shares().len(), 1);
    let waits = computer.transfer(id);
    let shown = (&waits["state"], &waits["name"], &waits["filesDone"]);
    assert_eq!(shown, (&json!("running"), &json!("photos"), &json!(0)));
    assert!(stream.rest().1);
    // Cancel works while it waits for that.
    let mut stream = other.fetch(&other.share_number(1));
    stream.0.read_to_end(&mut rest).expect("the end");
    assert_eq!(computer.transfer(id)["filesDone"], 1);
    computer.cancel(id);
    wait_until("the end", || computer.transfer(id)["state"] == "cancelled");

    // It closes, but without "saved".
    let id = computer.send(&other.peer.id, &[&photos]);
    let mut stream = other.fetch(&other.share_number(2));
    stream.0.read_to_end(&mut rest).expect("the end");
    drop(stream);
    let error = computer.wait_for_failure(id);
    assert!(error.contains("(it was not saved)"), "{error}");

    // But not for ever.
    let id = computer.send(&other.peer.id, &[&photos]);
    let mut stream = other.fetch(&other.share_number(3));
    stream.read(1000);
    let error = computer.wait_for_failure(id);
    assert!(error.starts_with("'photos"), "{error}");
    assert!(error.ends_with("the device does not answer"), "{error}");
}

/// All of the folder is on the way, and the slow disk there says now and then that it is still busy.
#[test]
fn a_device_that_is_still_busy_gets_more_time() {
    let computer = Computer::sending(&[SHORT_LIMIT, ("DESKWEAVE_FILES_FOLDER_WAIT_MS", "4000")]);
    let other = computer.device(0);
    let photos = computer.folder("photos", 3);
    let mut sent = 0;
    let mut start = || {
        let id = computer.send(&other.peer.id, &[&photos]);
        let mut stream = other.fetch(&other.share_number(sent));
        stream.0.read_to_end(&mut Vec::new()).expect("the end");
        sent += 1;
        (id, stream)
    };
    let is_busy = |stream: &mut Incoming| {
        // Together longer than the limit, and each far below it: other tests need the processor, too.
        for _ in 0..5 {
            thread::sleep(Duration::from_millis(1000));
            stream.0.write_all(&[0]).expect("still there");
            stream.0.flush().expect("still there");
        }
    };
    let shown = |id| {
        let transfer = computer.transfer(id);
        let part = |key: &str| transfer[key].clone();
        [part("state"), part("folders"), part("saving")]
    };
    let (id, mut stream) = start();
    is_busy(&mut stream);
    let bytes = json!([3 * 4096]);
    assert_eq!(shown(id), [json!("running"), bytes, json!(true)]);
    assert!(stream.rest().1);
    wait_until("saved", || computer.transfer(id)["state"] == "done");
    assert_eq!(shown(id), [json!("done"), json!([]), json!(false)]);

    // To be busy is not yet to have saved it.
    let (id, mut stream) = start();
    is_busy(&mut stream);
    drop(stream);
    let error = computer.wait_for_failure(id);
    assert!(error.contains("(it was not saved)"), "{error}");
    let (id, mut stream) = start();
    is_busy(&mut stream);
    let error = computer.wait_for_failure(id);
    assert!(error.ends_with(NOT_SAID), "{error}");
    // Nobody is busy for ever: it stops while more still comes.
    let (id, mut stream) = start();
    let is_stopped = (0..1000).any(|_| stream.0.write_all(&[0; 1 << 16]).is_err());
    assert!(is_stopped, "it reads all of 64 MiB");
    let error = computer.wait_for_failure(id);
    assert!(error.ends_with(NOT_SAID), "{error}");

    // Of two folders each has its own size, not the sum so far.
    let more = computer.folder("more", 2);
    let id = computer.send(&other.peer.id, &[&photos, &more]);
    let _stream = other.fetch(&other.share_number(4));
    assert_eq!(
        computer.transfer(id)["folders"],
        json!([3 * 4096, 2 * 4096])
    );
}

/// A new folder with so many files of this content.
fn many_files(folder: &Path, files: usize, content: &[u8]) -> String {
    fs::create_dir(folder).expect("mkdir");
    for n in 0..files {
        fs::write(folder.join(n.to_string()), content).expect("write");
    }
    folder.display().to_string()
}

/// What this daemon says about its newest transfer.
fn newest(daemon: &DaemonGuard) -> Value {
    let status = daemon.ipc_call("files", json!({})).result.expect("files");
    status["transfers"][0].clone()
}

/// While its disk works, neither side may be silent for long. The signs are counted, and nobody waits for them with
/// a short limit: a busy computer can stand still for seconds, and that is silence, too.
#[test]
fn a_slow_disk_gives_signs_of_life() {
    let computer = Computer::sending(&[
        ("DESKWEAVE_DISK_DELAY_MS", "13"),
        ("DESKWEAVE_FILES_FOLDER_WAIT_MS", "3000"), // a sign after 100 ms at the earliest
    ]);
    // One step of the disk for each file, and after half a second it stops for a sign. So it does at most 40 of them
    // at once, and fewer if it is slower.
    let (files, signs) = (120, 120 / 40);
    let other = computer.device(0);
    other.announce_folder("there", json!({}), -1);
    let mut stream = other.accept();
    let empty = (0..files).flat_map(|n| file(&n.to_string(), b"", 0));
    let content: Vec<u8> = empty.chain(*b"E").collect();
    stream.write_all(&content).expect("send");
    stream.conn.send_close_notify();
    stream.flush().expect("send the end");
    let mut busy = Vec::new();
    stream.read_to_end(&mut busy).expect("saved");
    assert!(busy.len() >= signs, "{} signs", busy.len());

    let here = many_files(&computer.daemon.tmp.path().join("here"), files, b"");
    let id = computer.send(&other.peer.id, &[&here]);
    let long = Duration::from_secs(60);
    wait_for("it is counted", long, || !other.shares().is_empty());
    let mut stream = other.fetch(&other.share_number(0));
    let pieces = stream.pieces();
    assert!(pieces >= signs, "{pieces} pieces");
    assert!(stream.rest().1);
    computer.wait_for_the_end(id);
}

/// The sender has sent all of it, also its end, and waits. What is stopped then is not saved.
#[test]
fn a_folder_that_is_stopped_after_its_end_leaves_nothing() {
    let [a, b] = two_different_computers(&[], &[("DESKWEAVE_DISK_DELAY_MS", "10")]);
    let many = many_files(&a.tmp.path().join("many"), 700, b"1");
    for is_cancel in [true, false] {
        let out = a.run_cli(&["send", "--no-wait", &b.device_id, &many]);
        assert!(out.status.success(), "{out:?}");
        wait_until("all is on the way", || newest(&a)["bytesDone"] == 700);
        let coming = newest(&b);
        assert!(coming["bytesDone"].as_u64() < Some(600), "{coming}");
        thread::sleep(Duration::from_millis(200)); // the end, too
        if is_cancel {
            let id = newest(&a)["id"].to_string();
            assert!(a.run_cli(&["files", "cancel", &id]).status.success());
        } else {
            a.choose("deny", &b.device_id, &["files-send"]);
        }
        wait_until("it has ended there", || {
            newest(&b)["id"] == coming["id"] && newest(&b)["state"] != "running"
        });
        let ended = newest(&b);
        assert_eq!(ended["state"], "failed");
        let error = ended["error"].as_str().expect("an error");
        assert!(error.contains("the folder is incomplete after"), "{error}");
        let downloads = b.tmp.path().join("Downloads");
        wait_until("nothing is left", || names_in(&downloads).is_empty());
    }
}

/// The end is here, and right behind it the sender stops it after all. Only the last look sees that.
#[cfg(unix)] // Windows forgets what came before a reset, also the end
#[test]
fn a_folder_that_is_stopped_together_with_its_end_leaves_nothing() {
    let computer = Computer::start(&[]);
    let phone = computer.device(0);
    phone.announce_folder("Photos", json!({}), -1);
    let mut stream = phone.accept();
    // It writes when its buffer of 256 KiB is full, or at the end: so just as much, without the end.
    let content = some_bytes(256 * 1024 - file("a", b"", 0).len() - 1);
    let all = [file("a", &content, 0), b"E".to_vec()].concat();
    stream.write_all(&all).expect("send");
    stream.flush().expect("send");
    wait_until("all is on the disk", || {
        computer.wait_for("running")["bytesDone"] == content.len()
    });
    // It sleeps until both are there.
    signal(&computer.daemon, "-STOP");
    let socket = socket2::SockRef::from(&stream.sock);
    let reset = socket.set_linger(Some(Duration::ZERO));
    reset.expect("a reset at the end");
    stream.conn.send_close_notify();
    stream.flush().expect("send the end");
    // A Mac drops a reset that comes before it has confirmed what is ahead of it. A close is confirmed at once.
    let closed = stream.sock.shutdown(std::net::Shutdown::Write);
    closed.expect("close");
    drop(stream);
    // It has arrived when something later has.
    let later = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
    TcpStream::connect(later.local_addr().expect("an address")).expect("connect");
    signal(&computer.daemon, "-CONT");
    let failed = computer.wait_for("failed");
    let error = failed["error"].as_str().expect("an error");
    assert!(error.contains("the folder is incomplete after"), "{error}");
    computer.wait_until_empty();
}

#[cfg(unix)]
#[test]
fn a_folder_that_may_not_be_read_is_named_but_not_in_the_log() {
    let computer = Computer::sending(&[]);
    let other = computer.device(0);
    let photos = computer.folder("photos", 3);
    let locked = Path::new(&photos).join("secret");
    fs::create_dir(&locked).expect("mkdir");
    let mode = |mode| {
        let mode = fs::Permissions::from_mode(mode);
        fs::set_permissions(&locked, mode).expect("chmod");
    };
    mode(0o000);
    if fs::read_dir(&locked).is_ok() {
        eprintln!("skipped: root may read everything");
        return;
    }
    let id = computer.send(&other.peer.id, &[&photos]);
    let error = computer.wait_for_failure(id);
    mode(0o700);
    assert!(error.starts_with("'photos/secret': "), "{error}");
    assert!(error.contains("Permission denied"), "{error}");
    assert!(other.shares().is_empty());
    assert!(!computer.daemon.stderr_text().contains("secret"));
}

/// The sender stands still for longer than it waits for the answer, and the answer comes meanwhile.
#[cfg(unix)]
#[test]
fn an_answer_that_came_while_the_sender_stood_still_counts() {
    // Longer than a busy Mac needs between the end of a file and the signal.
    let computer = Computer::sending(&[("DESKWEAVE_FILES_FOLDER_WAIT_MS", "3000")]);
    let other = computer.device(0);
    // It can be right by chance, so there are some of them.
    for n in 0..4 {
        let path = computer.file(&n.to_string(), b"1");
        let id = computer.send(&other.peer.id, &[path]);
        let mut stream = other.fetch(&other.share_number(n));
        // Not `rest`: that answers at once.
        stream.0.read_to_end(&mut Vec::new()).expect("the file");
        signal(&computer.daemon, "-STOP");
        thread::sleep(Duration::from_millis(3500));
        stream.0.conn.send_close_notify();
        stream.0.flush().expect("say that it is saved");
        signal(&computer.daemon, "-CONT");
        computer.wait_for_the_end(id);
    }
}

/// What comes behind a folder does not have to wait for its disk, also not with the next command. The limits are the
/// usual ones: `a_slow_disk_gives_signs_of_life` counts the signs.
#[test]
fn slow_disks_stop_neither_a_folder_nor_what_is_behind_it() {
    let [a, b] = two_computers(&[("DESKWEAVE_DISK_DELAY_MS", "13")]);
    let at = |name: &str| a.tmp.path().join(name);
    let [p1, p2] = [("p1", 60), ("p2", 40)].map(|(name, files)| many_files(&at(name), files, b""));
    let [one, two] = ["one", "two"].map(|name| {
        fs::write(at(name), b"1").expect("write");
        at(name).display().to_string()
    });
    for paths in [&[&p1, &p2, &one, &two][..], &[&p2], &[&one, &two]] {
        let paths: Vec<&str> = paths.iter().map(|path| path.as_str()).collect();
        let out = a.run_cli(&[&["send", &b.device_id][..], &paths].concat());
        assert!(out.status.success(), "{paths:?}: {out:?}");
        if paths == [p2.as_str()] {
            // "Sent" means that it is there.
            let there = names_in(&b.tmp.path().join("Downloads"));
            assert!(there.contains(&"p2 2".into()), "{there:?}");
        }
    }
}

/// To fetch a file from a cloud drive takes twice as long as the other side waits.
const FROM_A_CLOUD: [(&str, &str); 2] = [
    ("DESKWEAVE_DISK_CLOUD_MS", "6000"),
    ("DESKWEAVE_PAYLOAD_TIMEOUT_MS", "3000"),
];

#[test]
fn a_folder_is_saved_although_the_file_behind_it_is_slow() {
    let [a, b] = two_computers(&FROM_A_CLOUD);
    let photos = make_folder(&a.tmp.path().join("photos"), 3);
    let cloud = a.tmp.path().join("cloud").display().to_string();
    fs::write(&cloud, b"1").expect("write");
    let out = a.run_cli(&["send", &b.device_id, &photos, &cloud]);
    assert!(out.status.success(), "{out:?}");
    let downloads = b.tmp.path().join("Downloads");
    wait_until("both", || names_in(&downloads) == ["cloud", "photos"]);
}

/// Nothing else comes while it is fetched. The first one of a folder has nothing before it.
#[test]
fn a_folder_with_a_file_from_a_cloud_drive_arrives() {
    let [a, b] = two_computers(&FROM_A_CLOUD);
    let folder = a.tmp.path().join("mine");
    fs::create_dir(&folder).expect("mkdir");
    let content = |name: &str| name.repeat(100).into_bytes();
    for names in [&["cloud 1"][..], &["cloud 1", "here", "cloud 2"]] {
        for name in names {
            fs::write(folder.join(name), content(name)).expect("write");
        }
        let out = a.run_cli(&["send", &b.device_id, &folder.display().to_string()]);
        assert!(out.status.success(), "{names:?}: {out:?}");
        let came = b.tmp.path().join("Downloads");
        let came = came.join(["mine", "mine 2"][usize::from(names.len() > 1)]);
        assert_eq!(names_in(&came).len(), names.len());
        for name in names {
            let there = fs::read(came.join(name)).expect("read");
            assert!(there == content(name), "{name}");
        }
    }
}

/// Each needs a bit less than the time after which a sign goes out.
#[test]
fn a_folder_of_many_short_waits_arrives() {
    let slow = ("DESKWEAVE_DISK_CLOUD_MS", "1300");
    let [a, b] = two_computers(&[slow, ("DESKWEAVE_PAYLOAD_TIMEOUT_MS", "3000")]);
    let folder = many_files(&a.tmp.path().join("cloud"), 5, b"1");
    let out = a.run_cli(&["send", &b.device_id, &folder]);
    assert!(out.status.success(), "{out:?}");
}

/// It stands still for longer than its own limit. If the other one has hung up meanwhile, that is not its fault, also if
/// it had said before that it is busy.
#[cfg(unix)]
#[test]
fn a_sender_that_stood_still_goes_on_or_says_so() {
    let limit = ("DESKWEAVE_PAYLOAD_TIMEOUT_MS", "3000");
    // Not many short waits: a Mac makes 45 ms of 13, and to count the folder must not take longer than the limit.
    let slow = ("DESKWEAVE_DISK_CLOUD_MS", "2500");
    let busy = ("DESKWEAVE_FILES_FOLDER_WAIT_MS", "300");
    for there in [&[busy][..], &[busy, limit]] {
        let [a, b] = two_different_computers(&[slow, limit], there);
        let folder = many_files(&a.tmp.path().join("cloud"), 2, b"1");
        thread::scope(|scope| {
            let sending = scope.spawn(|| a.run_cli(&["send", &b.device_id, &folder]));
            // The first sign has gone out then, and an answer has come: busy.
            wait_until("it reads the second one", || {
                newest(&a)["bytesDone"].as_u64() > Some(0)
            });
            signal(&a, "-STOP");
            thread::sleep(Duration::from_secs(5));
            signal(&a, "-CONT");
            let out = sending.join().expect("send");
            assert!(out.status.success(), "{out:?}");
            // It goes on by itself then, so only the log knows why.
            let log = a.stderr_text();
            let says_so = log.contains("took too long to read this here");
            assert_eq!(says_so, there.contains(&limit), "{log}");
        });
    }
}

/// To a device that cannot be asked for the rest. `wait_for_failure` compares the reason, which the app has words for.
#[cfg(unix)]
#[test]
fn a_sender_that_stood_still_names_the_reason() {
    let computer = Computer::sending(&FROM_A_CLOUD);
    let other = computer.device(0);
    let folder = many_files(&computer.daemon.tmp.path().join("cloud"), 1, b"1");
    let id = computer.send(&other.peer.id, &[folder]);
    let mut stream = other.fetch(&other.share_number(0));
    stream.0.read_exact(&mut [0]).expect("a sign of life");
    signal(&computer.daemon, "-STOP");
    thread::sleep(Duration::from_secs(4));
    drop(stream);
    signal(&computer.daemon, "-CONT");
    let error = computer.wait_for_failure(id);
    assert!(error.contains("took too long to read this here"), "{error}");
}

#[test]
fn a_file_ends_before_a_slow_one_is_there() {
    let computer = Computer::sending(&FROM_A_CLOUD);
    let phone = computer.device(0);
    let paths = ["a", "cloud"].map(|name| computer.file(name, name.as_bytes()));
    let start = Instant::now();
    let id = computer.send(&phone.peer.id, &paths);
    let mut stream = phone.fetch(&phone.share_number(0));
    assert!(stream.rest() == (b"a".to_vec(), true));
    assert!(start.elapsed() < Duration::from_secs(6), "it waited");
    let shows = |id, done: u64, name: &str| {
        let transfer = computer.transfer(id);
        transfer["filesDone"] == done && transfer["name"] == name
    };
    wait_until("the slow one is named", || shows(id, 1, "cloud"));
    assert_eq!(phone.shares().len(), 1);
    let mut stream = phone.fetch(&phone.share_number(1));
    assert!(stream.rest() == (b"cloud".to_vec(), true));
    computer.wait_for("done");

    let id = computer.send(&phone.peer.id, &[&paths[1]]);
    wait_until("the first one is named", || shows(id, 0, "cloud"));
    assert_eq!(phone.shares().len(), 2);
}

#[test]
fn a_slow_file_between_two_computers_joins_the_others_and_can_be_cancelled() {
    let gap = [("DESKWEAVE_FILES_BATCH_GAP_MS", "3000")];
    let [a, b] = two_computers(&[&FROM_A_CLOUD[..], &gap].concat());
    let paths = ["one", "cloud", "two"].map(|name| {
        let path = a.tmp.path().join(name);
        fs::write(&path, b"1").expect("write");
        path.display().to_string()
    });
    let send = || {
        let [one, cloud, two] = &paths;
        a.run_cli(&["send", &b.device_id, one, cloud, two])
    };
    assert!(send().status.success());
    let all = json!(3);
    wait_until("all of them", || newest(&b)["filesDone"] == all);
    let id = newest(&b)["id"].clone();
    thread::scope(|scope| {
        let second = scope.spawn(send);
        // The sender keeps the connection open for a moment after the content.
        wait_until("the content of the first one", || {
            newest(&b)["id"] != id && newest(&b)["bytesDone"] == 1
        });
        let before = newest(&b)["id"].as_u64().expect("a number");
        assert_eq!(
            Some(before),
            id.as_u64().map(|id| id + 1),
            "one entry for each"
        );
        let cancel = b.run_cli(&["files", "cancel", &before.to_string()]);
        assert!(cancel.status.success());
        assert!(!second.join().expect("send").status.success());
    });
    assert_eq!(newest(&b)["state"], "cancelled");
    let names = names_in(&b.tmp.path().join("Downloads"));
    assert!(!names.contains(&"cloud 2".into()), "{names:?}");
}

#[test]
fn who_hangs_up_before_a_slow_file_ends_the_transfer_at_once() {
    let computer = Computer::sending(&FROM_A_CLOUD);
    let other = computer.device(0);
    let paths = [computer.folder("photos", 3), computer.file("cloud", b"1")];
    let start = Instant::now();
    let id = computer.send(&other.peer.id, &paths);
    let mut stream = other.fetch(&other.share_number(0));
    stream.read(1000);
    drop(stream);
    let error = computer.wait_for_failure(id);
    assert!(
        error.starts_with("'photos': the device stopped it"),
        "{error}"
    );
    assert!(start.elapsed() < Duration::from_secs(6), "it waited");
    assert_eq!(other.shares().len(), 1);
}

#[test]
fn files_and_folders_between_two_computers() {
    let [a, b] = two_computers(&[
        ("DESKWEAVE_DISK_DELAY_MS", "3"),
        ("DESKWEAVE_FILES_BATCH_GAP_MS", "600"),
    ]);
    let at = |name: &str| a.tmp.path().join(name);
    let photos = make_folder(&at("Photos"), 300);
    let more = make_folder(&at("more"), 200);
    fs::create_dir(at("nothing")).expect("mkdir");
    fs::write(at("one"), b"1").expect("write");
    fs::write(at("two"), b"2").expect("write");
    let [one, two, nothing] = ["one", "two", "nothing"].map(|n| at(n).display().to_string());
    let send = |paths: &[&str]| {
        let out = a.run_cli(&[&["send", &b.device_id][..], paths].concat());
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8(out.stdout).expect("utf-8");
        text.lines().last().map(str::to_owned).unwrap_or_default()
    };
    let last = send(&[&one, &photos, &nothing, &two, &more]);
    assert_eq!(last, "arrived 5 items, 2 items were not sent");
    wait_until("all of it", || newest(&b)["state"] == "done");
    let done = newest(&b);
    assert_eq!((&done["files"], &done["filesDone"]), (&json!(5), &json!(5)));
    assert_eq!(done["bytesDone"], 500 * 4096 + 2);
    let downloads = b.tmp.path().join("Downloads");
    assert_eq!(
        names_in(&downloads),
        ["Photos", "more", "nothing", "one", "two"]
    );
    for n in 0..300 {
        let file = format!("Photos/{}/{n}", n / 100);
        assert!(fs::read(downloads.join(file)).expect("read") == some_bytes(4096));
    }
    assert_eq!(send(&[&photos]), "arrived Photos, 1 item was not sent");
    wait_until("the second one", || {
        names_in(&downloads).contains(&"Photos 2".into())
    });
}

/// 33 open listings on one side, many small files on the other.
#[cfg(target_os = "linux")]
#[test]
fn a_folder_needs_little_memory() {
    let [a, b] = two_computers(&[]);
    // As deep as it may be, and with full listings on each level: all of them are open at once.
    let folders = ["many", "more"].map(|name| {
        let folder = a.tmp.path().join(name);
        let mut path = folder.clone();
        for _ in 0..=32 {
            fs::create_dir(&path).expect("mkdir");
            for n in 0..1300 {
                fs::write(path.join(format!("file {n}")), b"").expect("write");
            }
            path.push("d");
        }
        folder.display().to_string()
    });
    let memory = |d: &DaemonGuard| proc_status_of(d, "RssAnon:");
    let open_files = |d: &DaemonGuard| {
        let open = fs::read_dir(format!("/proc/{}/fd", d.pid().expect("pid")));
        open.expect("read").count()
    };
    let idle = [&a, &b].map(|d| (memory(d), open_files(d)));
    let (mut most, mut most_open) = ([0; 2], [0; 2]);
    let start = Instant::now();
    let args = ["send", &b.device_id, &folders[0], &folders[1]];
    thread::scope(|scope| {
        let command = scope.spawn(|| a.run_cli(&args).status.success());
        while !(command.is_finished() && b.tmp.path().join("Downloads/more").exists()) {
            for (n, d) in [&a, &b].into_iter().enumerate() {
                most[n] = most[n].max(memory(d).saturating_sub(idle[n].0));
                most_open[n] = most_open[n].max(open_files(d).saturating_sub(idle[n].1));
            }
            assert!(start.elapsed() < Duration::from_secs(60));
            thread::sleep(Duration::from_millis(5));
        }
        assert!(command.join().expect("the command"));
    });
    let time = start.elapsed();
    println!("in {time:?}, {most:?} KiB and {most_open:?} open files more");
    assert!(most.iter().all(|more| *more <= 2048), "{most:?} KiB more");
    // A Mac allows 256 for all that a program does.
    assert!(most_open.iter().all(|more| *more <= 40), "{most_open:?}");

    // Stopped in the middle, by one side or the other: what is deleted then needs its listings, too.
    let downloads = b.tmp.path().join("Downloads");
    let before = names_in(&downloads).len();
    let deepest = ["d"; 32].join("/");
    for n in 0..4 {
        let rest = memory(&b);
        let sent = a.run_cli(&["send", "--no-wait", &b.device_id, &folders[0]]);
        assert!(sent.status.success(), "{sent:?}");
        wait_until("all levels are there", || {
            let hidden = names_in(&downloads).into_iter();
            let mut hidden = hidden.filter(|name| name.starts_with(".deskweave"));
            hidden.any(|name| downloads.join(name).join(&deepest).exists())
        });
        let stops = [&a, &b][n % 2];
        let id = newest(stops)["id"].to_string();
        let stopped = stops.run_cli(&["files", "cancel", &id]);
        assert!(stopped.status.success(), "{stopped:?}");
        wait_until("nothing is left", || names_in(&downloads).len() == before);
        // The sender asks once before it knows that it was stopped there.
        wait_until("both know it", || {
            let state = newest(&a)["state"].clone();
            state == "cancelled" || state == "failed"
        });
        // Each time a little stays, up to 450 KiB after 30 times.
        wait_until("the memory is given back", || memory(&b) <= rest + 200);
    }
}

/// A scanner holds the complete file, and the person cancels meanwhile. The last name shows how it looks.
#[cfg(windows)]
#[test]
fn a_file_that_was_cancelled_does_not_appear_later() {
    use std::os::windows::fs::OpenOptionsExt;
    let computer = Computer::start(&[]);
    let phone = computer.device(0);
    phone.announce("a", 5);
    let mut stream = phone.accept();
    stream.write_all(b"12").expect("send");
    stream.flush().expect("flush");
    wait_until("a partial file", || computer.names().len() == 1);
    let part = computer.downloads().join(&computer.names()[0]);
    // Others may read and write it meanwhile, but not rename or delete it.
    let held = fs::File::options().read(true).share_mode(1 | 2).open(part);
    finish(stream, b"345");
    // Time to begin with the end. If that was too short, this test only sees less.
    thread::sleep(Duration::from_millis(300));
    computer.cancel(&computer.transfers()[0]["id"]);
    drop(held.expect("open"));
    wait_until("nothing", || computer.names().is_empty());
    assert_eq!(computer.transfers()[0]["state"], "cancelled");

    phone.send_file("invoice.pdf.lnk", b"1");
    let done = computer.wait_for("done");
    assert_eq!(computer.names(), ["invoice.pdf.lnk.download"]);
    assert!(
        done.to_string().contains("invoice.pdf.lnk.download"),
        "{done}"
    );
}

/// A small disk of its own, in a file. Only for an administrator.
#[cfg(windows)]
struct SmallDisk {
    file: PathBuf,
}

#[cfg(windows)]
impl SmallDisk {
    /// Its folder is `at`, and it has the file system of USB sticks, which knows no marks.
    fn new(file: PathBuf, at: &Path) -> Self {
        fs::create_dir(at).expect("mkdir");
        let disk = Self { file };
        disk.diskpart(&format!(
            "create vdisk file=\"{}\" maximum=200\nattach vdisk\ncreate partition primary\n\
             format fs=fat32 quick\nassign mount=\"{}\"\n",
            disk.file.display(),
            at.display()
        ));
        disk
    }

    fn pull_out(&self) {
        // `diskpart` may say here that it is not even there.
        let command = format!("Dismount-DiskImage -ImagePath '{}'", self.file.display());
        let out = output(Command::new("powershell").args(["-NoProfile", "-Command", &command]));
        assert!(out.status.success(), "{out:?}");
    }

    fn diskpart(&self, script: &str) {
        let path = self.file.with_extension("txt");
        fs::write(&path, script).expect("write");
        let out = output(Command::new("diskpart").arg("/s").arg(&path));
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{said}");
    }
}

#[cfg(windows)]
#[test]
fn a_real_disk_that_is_small_and_goes_away() {
    if std::env::var_os("DESKWEAVE_TEST_ADMIN").is_none() {
        eprintln!("no administrator, nothing tested");
        return;
    }
    let computer = Computer::start(&[]);
    let phone = computer.device(0);
    let at = computer.daemon.tmp.path().join("stick");
    let disk = SmallDisk::new(computer.daemon.tmp.path().join("disk.vhdx"), &at);
    computer.cli(&["files", "folder", &at.to_string_lossy()]);
    let names = || {
        let mut names = names_in(&at);
        names.retain(|name| name != "System Volume Information");
        names
    };

    let content = some_bytes(3_000_000);
    phone.send_file("NUL.jpg", &content);
    computer.wait_for("done");
    phone.announce("nul.JPG", 0);
    wait_until("both", || names() == ["_NUL.jpg", "_nul 2.JPG"]);
    assert!(fs::read(at.join("_NUL.jpg")).expect("read") == content);

    // A folder. And one that is broken off: this disk deletes in the old way.
    let folder = [folder("a:b"), file("CON", b"1", 0), b"UE".to_vec()].concat();
    phone.announce_folder("Photos", json!({}), -1);
    finish(phone.accept(), &folder);
    wait_until("the folder", || names().contains(&"Photos".to_owned()));
    assert_eq!(names_in(&at.join("Photos/a_b")), ["_CON"]);
    phone.announce_folder("Photos", json!({}), -1);
    let mut stream = phone.accept();
    stream.write_all(&folder[..folder.len() - 1]).expect("send");
    stream.flush().expect("send");
    wait_until("a partial folder", || names().len() == 4);
    drop(stream);
    wait_until("nothing is left of it", || names().len() == 3);
    fs::remove_dir_all(at.join("Photos")).expect("remove");

    // 100 MB stay free, so there is no room for this.
    phone.announce("big", 110 << 20);
    assert!(is_closed(&mut phone.accept().sock));
    let failed = computer.wait_for("failed");
    assert_eq!(failed["error"], "not enough free disk space");

    phone.announce("half", 50 << 20);
    let mut stream = phone.accept();
    let block = some_bytes(1 << 20);
    stream.write_all(&block).expect("send");
    wait_until("a partial file", || names().len() == 3);
    thread::scope(|scope| {
        let pull = scope.spawn(|| disk.pull_out());
        // That can take longer than the limit for silence.
        while !pull.is_finished() {
            let _ = stream.write_all(&[0; 1000]);
            thread::sleep(Duration::from_millis(50));
        }
    });
    let sent = (0..45).take_while(|_| stream.write_all(&block).is_ok());
    let _ = sent.count();
    let _ = stream.flush();
    drop(stream);
    let failed = computer.wait_for("failed");
    let error = failed["error"].as_str().expect("an error");
    assert!(error.contains("os error"), "{error}");
    // Meanwhile the next ones go to Downloads.
    phone.send_file("after", b"1");
    wait_until("the next file", || computer.names() == ["after"]);
    assert_eq!(computer.files(json!({}))["why"], "folder_missing");
}

/// The next file goes out before the answer to this one, but never the one after that.
#[test]
fn a_sent_file_counts_when_the_other_side_has_saved_it() {
    let computer = Computer::sending(&[]);
    let other = computer.device(0);
    let files = ["a", "b", "c"].map(|name| computer.file(name, b"1"));
    let id = computer.send(&other.peer.id, &[&files[0], &files[1], &files[2]]);
    let mut open: Vec<Incoming> = Vec::new();
    for n in 0..2 {
        let mut stream = other.fetch(&other.share_number(n));
        stream.read(1); // the end of the second one waits for the first answer
        open.push(stream);
    }
    thread::sleep(Duration::from_millis(500));
    assert_eq!(other.shares().len(), 2);
    let transfer = computer.transfer(id);
    assert_eq!(
        (&transfer["filesDone"], &transfer["name"]),
        (&json!(0), &json!("b"))
    );
    assert!(open[0].rest().1);
    let mut last = other.fetch(&other.share_number(2));
    assert_eq!(computer.transfer(id)["filesDone"], 1);
    assert!(open[1].rest().1);
    last.0.read_to_end(&mut Vec::new()).expect("the end");
    wait_until("only the last one is missing", || {
        let transfer = computer.transfer(id);
        transfer["filesDone"] == 2 && transfer["saving"] == true
    });
    assert_eq!(computer.transfer(id)["state"], "running");
    assert!(last.rest().1);
    computer.wait_for_the_end(id);
    let transfer = computer.transfer(id);
    let shown = (
        &transfer["filesDone"],
        &transfer["confirmed"],
        &transfer["saving"],
    );
    assert_eq!(shown, (&json!(3), &json!(true), &json!(false)));
}

#[test]
fn a_sent_file_without_an_answer_has_not_arrived() {
    let computer = Computer::sending(&[SHORT_LIMIT, ("DESKWEAVE_FILES_FOLDER_WAIT_MS", "3000")]);
    let other = computer.device(0);
    let [a, b] = ["a", "b"].map(|name| computer.file(name, b"1"));
    // It ends without "saved", while the next one waits already.
    let id = computer.send(&other.peer.id, &[&a, &b]);
    let mut stream = other.fetch(&other.share_number(0));
    stream.0.read_to_end(&mut Vec::new()).expect("the end");
    other.share_number(1);
    drop(stream);
    let error = computer.wait_for_failure(id);
    assert!(
        error.starts_with("'a': ") && error.contains("(it was not saved)"),
        "{error}"
    );
    assert_eq!(computer.transfer(id)["filesDone"], 0);

    // It says nothing at all. It has as long as for a folder.
    let start = Instant::now();
    let id = computer.send(&other.peer.id, &[&a]);
    let mut stream = other.fetch(&other.share_number(2));
    stream.0.read_to_end(&mut Vec::new()).expect("the end");
    let error = computer.wait_for_failure(id);
    assert!(error.ends_with(NOT_SAID), "{error}");
    assert!(start.elapsed() > Duration::from_millis(2500), "too short");

    // What fails behind a file does not take that one away.
    let id = computer.send(&other.peer.id, &[&a, &b]);
    let mut stream = other.fetch(&other.share_number(3));
    stream.0.read_to_end(&mut Vec::new()).expect("the end");
    drop(other.fetch(&other.share_number(4)));
    thread::sleep(Duration::from_millis(300));
    assert!(stream.rest().1);
    let error = computer.wait_for_failure(id);
    assert!(error.starts_with("'b': "), "{error}");
    assert_eq!(computer.transfer(id)["filesDone"], 1);

    // Both fail: the one that broke off first is named.
    let id = computer.send(&other.peer.id, &[&a, &b]);
    let mut stream = other.fetch(&other.share_number(5));
    stream.0.read_to_end(&mut Vec::new()).expect("the end");
    drop(other.fetch(&other.share_number(6)));
    thread::sleep(Duration::from_millis(300));
    drop(stream);
    let error = computer.wait_for_failure(id);
    assert!(error.starts_with("'b': "), "{error}");
    assert_eq!(computer.transfer(id)["filesDone"], 0);
}

/// A connection for a file outlives a short break of the link. But if nothing comes after it, nobody waits for long, and
/// the next job goes on.
#[test]
fn a_lost_link_shortens_the_wait_for_the_answer() {
    // The way back takes half a second alone, and it has half of this time.
    let computer = Computer::sending(&[(SHORT_LIMIT.0, "5000")]);
    let mut other = computer.device(0);
    let file = computer.file("a", b"1");
    let sent = |other: &Device| {
        let before = other.shares().len();
        let id = computer.send(&other.peer.id, &[&file]);
        let mut stream = other.fetch(&other.share_number(before));
        stream.0.read_to_end(&mut Vec::new()).expect("the end");
        (id, stream)
    };
    let (id, mut stream) = sent(&other);
    other.peer.connect_again(&computer.daemon);
    assert!(stream.rest().1);
    computer.wait_for_the_end(id);

    for comes_back in [true, false] {
        let (id, _stream) = sent(&other);
        let next = computer.send(&other.peer.id, &[&file]);
        let start = Instant::now();
        if comes_back {
            other.peer.connect_again(&computer.daemon);
        } else {
            other.hang_up();
        }
        let error = computer.wait_for_failure(id);
        assert!(error.ends_with(NOT_SAID), "{error}");
        assert!(start.elapsed() < Duration::from_secs(5), "too long");
        if comes_back {
            assert!(other.fetch(&other.share_number(0)).rest().1);
            computer.wait_for_the_end(next);
        }
    }
}

/// All of it is there. To throw it away would also throw away files whose sender is only gone.
#[test]
fn a_file_that_is_stopped_while_it_is_saved_is_whole() {
    let [a, b] = two_different_computers(&[], &[("DESKWEAVE_DISK_DELAY_MS", "500")]);
    let path = a.tmp.path().join("1");
    fs::write(&path, b"1").expect("write");
    let args = json!({ "id": b.device_id, "paths": [path.display().to_string()] });
    a.ipc_call("send", args).result.expect("a transfer");
    wait_until("only the answer is missing", || {
        newest(&a)["saving"] == true
    });
    let id = newest(&a)["id"].to_string();
    assert!(a.run_cli(&["files", "cancel", &id]).status.success());
    let stopped = newest(&a);
    assert_eq!(
        (&stopped["state"], &stopped["why"], &stopped["error"]),
        (
            &json!("cancelled"),
            &json!("unanswered"),
            &json!("it was stopped, but one file may have arrived")
        )
    );
    wait_until("it is saved", || newest(&b)["state"] == "done");
    let downloads = b.tmp.path().join("Downloads");
    assert_eq!(fs::read(downloads.join("1")).expect("the file"), b"1");
}

/// The other side needs longer for the first one than a silent connection may last.
#[test]
fn a_file_before_one_that_cannot_be_read_counts() {
    let slow = [("DESKWEAVE_DISK_DELAY_MS", "1200")];
    let [a, b] = two_different_computers(&[SHORT_LIMIT], &slow);
    let paths = ["1", "2"].map(|name| {
        let path = a.tmp.path().join(name);
        fs::write(&path, b"1").expect("write");
        path.display().to_string()
    });
    let args = json!({ "id": b.device_id, "paths": paths });
    a.ipc_call("send", args).result.expect("a transfer");
    fs::remove_file(&paths[1]).expect("remove");
    wait_until("it fails", || newest(&a)["state"] == "failed");
    let failed = newest(&a);
    assert_eq!(
        (&failed["filesDone"], &failed["why"]),
        (&json!(1), &json!("cannot_read"))
    );
}

/// A folder had an answer before a file had one.
#[test]
fn an_older_version_confirms_only_folders() {
    let computer = Computer::sending(&[]);
    let mut lists = common::capabilities();
    lists.incoming.retain(|t| *t != packet::TYPE_SAVED);
    let other = computer.device_that_lists(0, lists);
    let (photos, file) = (computer.folder("photos", 1), computer.file("a", b"1"));
    for (n, (path, is_confirmed)) in [(&photos, true), (&file, false)].into_iter().enumerate() {
        let id = computer.send(&other.peer.id, &[path]);
        assert!(other.fetch(&other.share_number(n)).rest().1);
        computer.wait_for_the_end(id);
        assert_eq!(computer.transfer(id)["confirmed"], is_confirmed, "{path}");
    }
}

/// It has a connection, so its sender hears of it.
#[test]
fn an_empty_file_of_a_stopped_job_is_refused() {
    let computer = Computer::start(&[]);
    let other = computer.device(0);
    let body = |name: &str| json!({ "filename": name, "numberOfFiles": 3, "totalPayloadSize": 1 });
    other.send(packet::TYPE_SHARE, body("one"), Some(1));
    finish(other.accept(), b"1");
    wait_until("the first file", || computer.names() == ["one"]);
    computer.cancel(&computer.transfers()[0]["id"]);
    other.send(packet::TYPE_SHARE, body("empty"), Some(0));
    assert!(other.is_refused());
    assert_eq!(computer.names(), ["one"]);
}

#[test]
fn an_empty_file_has_an_answer_too() {
    let computer = Computer::sending(&[]);
    let other = computer.device(0);
    let (one, empty) = (computer.file("one", b"1"), computer.file("empty", b""));
    let id = computer.send(&other.peer.id, &[&empty, &one, &empty]);
    for n in 0..3 {
        let share = other.share_number(n);
        assert_eq!(share.payload_size, Some(i64::from(n == 1)));
        let transfer = computer.transfer(id);
        assert_ne!(transfer["state"], "done");
        assert!(n > 0 || transfer["confirmed"] == false, "nothing is there");
        assert!(other.fetch(&share).rest().1);
    }
    computer.wait_for_the_end(id);
    let transfer = computer.transfer(id);
    assert_eq!(
        (&transfer["filesDone"], &transfer["confirmed"]),
        (&json!(3), &json!(true))
    );
    // A phone gets no port for it, and has no answer.
    let phone = computer.phone(1);
    let id = computer.send(&phone.peer.id, &[&empty]);
    assert_eq!(phone.share_number(0).payload_port(), None);
    computer.wait_for_the_end(id);
    assert_eq!(computer.transfer(id)["confirmed"], false);
    let list = computer.cli(&["files"]);
    assert!(
        list.contains("out sent ") && list.contains("out arrived "),
        "{list}"
    );
}

/// `true`: the computer has closed properly.
fn is_confirmed(stream: &mut Tls) -> bool {
    stream.read_to_end(&mut Vec::new()).is_ok()
}

#[test]
fn only_who_waits_for_it_hears_that_a_file_is_saved() {
    let computer = Computer::start(&[("DESKWEAVE_FILES_FOLDER_WAIT_MS", "30")]);
    let (other, phone) = (computer.device(0), computer.phone(1));
    let end = |stream: &mut Tls| {
        stream.conn.send_close_notify();
        stream.flush().expect("send the end");
    };
    // It says that it is busy, too.
    let content = some_bytes(8 << 20);
    other.announce("large", content.len() as i64);
    let mut stream = other.accept();
    stream.write_all(&content).expect("send content");
    end(&mut stream);
    let mut busy = Vec::new();
    stream.read_to_end(&mut busy).expect("saved");
    assert!(!busy.is_empty() && busy.iter().all(|b| *b == 0));
    assert_eq!(computer.names(), ["large"]);

    // An empty one, with a connection.
    let body = json!({ "filename": "empty", "numberOfFiles": 1 });
    other.send(packet::TYPE_SHARE, body, Some(0));
    let mut stream = other.accept();
    end(&mut stream);
    assert!(is_confirmed(&mut stream));
    assert_eq!(computer.names(), ["empty", "large"]);

    // All bytes, but not the end. That is enough.
    other.announce("no end", 1);
    other.accept().write_all(b"1").expect("send content");
    phone.announce("phone", 1);
    let mut stream = phone.accept();
    stream.write_all(b"1").expect("send content");
    end(&mut stream);
    assert!(!is_confirmed(&mut stream), "as before");
    phone.announce("short", 1);
    phone.accept().write_all(b"1").expect("send content");
    let all = ["empty", "large", "no end", "phone", "short"];
    wait_until("these, too", || computer.names() == all);

    // Stopped here before it had its name.
    other.announce("cancelled", 1);
    let mut stream = other.accept();
    stream.write_all(b"1").expect("send content");
    let is_running = |t: &Value| t["state"] == "running" && t["bytesDone"] == 1;
    wait_until("all is here", || {
        computer.transfers().iter().any(is_running)
    });
    let running = computer.transfers().into_iter().find(is_running);
    computer.cancel(&running.expect("it runs")["id"]);
    assert!(!is_confirmed(&mut stream));
    wait_until("nothing is left of it", || computer.names() == all);
}

/// The link breaks right behind an announcement. Its sender waits for the answer all the same.
#[test]
fn a_break_behind_an_announcement_takes_no_answer_away() {
    let computer = Computer::start(&[]);
    let mut other = computer.device(0);
    // Only a file behind another one waits for a new link. A break seldom comes before the computer has looked at the
    // announcement: the test for that is `an_announcement_says_itself_what_its_sender_can_do`.
    for n in 0..10 {
        other.announce_of(10, &n.to_string(), 1);
        if n > 0 {
            other.peer.connect_again(&computer.daemon);
        }
        let mut stream = other.accept();
        stream.write_all(b"1").expect("send content");
        stream.conn.send_close_notify();
        stream.flush().expect("send the end");
        assert!(is_confirmed(&mut stream), "file {n}");
    }
    assert_eq!(computer.names().len(), 10);
}

/// The same break, and the computer still knows which file of the job it was. If it did not, it would let the last one come
/// again.
#[test]
fn a_break_behind_an_announcement_takes_no_place_away() {
    let computer = Computer::start(&[]);
    let mut other = computer.one_that_asks(0);
    for n in 0..10 {
        other.offer_place((7, n), 10, &n.to_string());
        if n > 0 {
            other.peer.connect_again(&computer.daemon);
        }
        arrives(other.accept());
    }
    let last = &mut other.asks((7, 9), 1, "9");
    assert_eq!(answer_to(last), Answer::IsHere);
}

/// All of the second file is on its way, but it has no name there yet. So it has not arrived.
#[test]
fn a_receiver_that_ends_before_the_name_has_not_got_the_file() {
    let slow = [("DESKWEAVE_DISK_DELAY_MS", "700")];
    let [a, mut b] = two_different_computers(&[], &slow);
    let paths = ["1", "2"].map(|name| {
        let path = a.tmp.path().join(name);
        fs::write(&path, b"1").expect("write");
        path.display().to_string()
    });
    let args = json!({ "id": b.device_id, "paths": paths });
    a.ipc_call("send", args).result.expect("a transfer");
    wait_until("only the last answer is missing", || {
        let t = newest(&a);
        t["saving"] == true && t["filesDone"] == 1
    });
    b.stop();
    wait_until("it waits for it", || newest(&a)["why"] == "away");
    let there = names_in(&b.tmp.path().join("Downloads"));
    let there = there.iter().filter(|name| !name.starts_with('.')).count();
    assert_eq!((&newest(&a)["filesDone"], there), (&json!(1), 1));
}

/// What the computer says to a question.
#[derive(Debug, PartialEq)]
enum Answer {
    GoOn,
    No,
    IsHere,
    Nothing,
}

fn answer_to(stream: &mut Tls) -> Answer {
    let mut byte = [0];
    match stream.read(&mut byte) {
        Ok(0) => Answer::IsHere,
        Ok(_) if byte == [1] => Answer::GoOn,
        Ok(_) => {
            assert_eq!(byte, [2]);
            assert!(is_confirmed(stream), "it closes properly");
            Answer::No
        }
        Err(_) => Answer::Nothing,
    }
}

/// Sends a file, and waits until it is saved.
fn arrives(mut stream: Tls) {
    stream.write_all(b"1").expect("send content");
    stream.conn.send_close_notify();
    stream.flush().expect("send the end");
    assert!(is_confirmed(&mut stream));
}

/// Three files, and the connection of the second one breaks off. Returns the number of the transfer.
fn breaks_off(computer: &Computer, other: &Device, job: i64) -> Value {
    other.offer_place((job, 0), 3, "a");
    arrives(other.accept());
    other.offer_place((job, 1), 3, "b");
    drop(other.accept());
    let failed = computer.wait_for("failed");
    assert_eq!(
        (&failed["filesDone"], &failed["restMayCome"]),
        (&json!(1), &json!(true))
    );
    failed["id"].clone()
}

#[test]
fn the_rest_of_a_job_comes_after_a_break() {
    let computer = Computer::start(&[]);
    let mut other = computer.one_that_asks(0);
    breaks_off(&computer, &other, 7);
    other.peer.connect_again(&computer.daemon);
    let mut stream = other.asks((7, 1), 2, "b");
    assert_eq!(answer_to(&mut stream), Answer::GoOn);
    // One more break. The question can come again.
    drop(stream);
    wait_until("it ends", || {
        let all = computer.transfers();
        all.iter().filter(|t| t["state"] == "failed").count() == 2
    });
    let may_come = |t: &Value| t["restMayCome"] == true;
    let all = computer.transfers();
    assert_eq!(
        all.iter().filter(|t| may_come(t)).count(),
        1,
        "the last one"
    );
    let mut stream = other.asks((7, 1), 2, "b");
    assert_eq!(answer_to(&mut stream), Answer::GoOn);
    arrives(stream);
    other.offer_place((7, 2), 2, "c");
    arrives(other.accept());
    let done = computer.wait_for("done");
    assert_eq!(
        (&done["files"], &done["filesDone"]),
        (&json!(2), &json!(2)),
        "a job of its own"
    );
    assert!(!computer.transfers().iter().any(may_come));
    wait_until("only these", || computer.names() == ["a", "b", "c"]);
}

#[test]
fn what_is_here_already_does_not_come_twice() {
    let computer = Computer::start(&[]);
    let other = computer.one_that_asks(0);
    // The sender does not hear that the first one is saved.
    other.offer_place((7, 0), 2, "a");
    finish(other.accept(), b"1");
    wait_until("it is saved", || computer.names() == ["a"]);
    let count = computer.transfers().len();
    assert_eq!(answer_to(&mut other.asks((7, 0), 2, "a")), Answer::IsHere);
    assert_eq!(computer.transfers().len(), count, "nothing to list");
    other.offer_place((7, 1), 2, "b");
    arrives(other.accept());
    computer.wait_for("done");
    assert_eq!(answer_to(&mut other.asks((7, 1), 1, "b")), Answer::IsHere);
    assert_eq!(computer.names(), ["a", "b"]);
}

#[test]
fn a_break_between_two_files_ends_what_was_there() {
    let computer = Computer::start(&[]);
    let other = computer.one_that_asks(0);
    other.offer_place((7, 0), 2, "a");
    arrives(other.accept());
    let mut stream = other.asks((7, 1), 1, "b");
    assert_eq!(answer_to(&mut stream), Answer::GoOn);
    let states = || {
        let all = computer.transfers();
        let state = |t: &Value| t["state"].as_str().map(str::to_owned);
        all.iter().filter_map(state).collect::<Vec<_>>()
    };
    assert_eq!(states(), ["running", "failed"]);
    arrives(stream);
    computer.wait_for("done");
    assert_eq!(states(), ["done", "failed"]);
}

/// This computer was restarted between two files, and the sender did not hear of it.
#[test]
fn a_file_before_the_first_one_that_was_seen_is_not_here() {
    let computer = Computer::start(&[]);
    let mut other = computer.one_that_asks(0);
    other.offer_place((7, 2), 3, "c");
    arrives(other.accept());
    assert_eq!(answer_to(&mut other.asks((7, 1), 2, "b")), Answer::No);
    // The same when the right was gone for a moment.
    breaks_off(&computer, &other, 8);
    other.choose("deny", &["files"]);
    other.choose("allow", &["files"]);
    other.offer_place((8, 2), 3, "c");
    arrives(other.accept());
    assert_eq!(answer_to(&mut other.asks((8, 1), 2, "b")), Answer::No);
}

#[test]
fn a_new_job_with_the_number_of_the_last_one_begins_from_nothing() {
    let computer = Computer::start(&[]);
    let other = computer.one_that_asks(0);
    for (place, name) in [(0, "a"), (1, "b")] {
        other.offer_place((7, place), 2, name);
        arrives(other.accept());
    }
    other.offer_place((7, 0), 2, "c");
    arrives(other.accept());
    assert_eq!(answer_to(&mut other.asks((7, 1), 1, "d")), Answer::GoOn);
}

/// The one before it is still open, and waits for its second file.
#[test]
fn a_new_job_does_not_count_for_the_last_one() {
    let computer = Computer::start(&[]);
    let other = computer.one_that_asks(0);
    other.offer_place((7, 0), 2, "a");
    arrives(other.accept());
    other.offer_place((8, 0), 1, "b");
    arrives(other.accept());
    let done = computer.wait_for("done");
    assert_eq!((&done["files"], &done["filesDone"]), (&json!(1), &json!(1)));
    let all = computer.transfers();
    let open = all.iter().find(|t| t["state"] == "running").expect("it");
    assert_eq!((&open["files"], &open["filesDone"]), (&json!(2), &json!(1)));
}

/// As after a restart between two files.
#[test]
fn a_stop_holds_also_for_a_job_whose_first_file_was_not_seen() {
    let computer = Computer::start(&[]);
    let other = computer.one_that_asks(0);
    other.offer_place((7, 1), 4, "b");
    let mut stream = other.accept();
    computer.cancel(&computer.wait_for("running")["id"]);
    assert_eq!(answer_to(&mut stream), Answer::Nothing);
    for (place, name) in [(2, "c"), (3, "d")] {
        other.offer_place((7, place), 4, name);
        assert!(other.is_refused());
    }
    computer.wait_until_empty();
}

#[test]
fn receiving_that_was_off_forgets_the_job() {
    let computer = Computer::start(&[]);
    let mut other = computer.one_that_asks(0);
    breaks_off(&computer, &other, 7);
    computer.cli(&["feature", "off", "files-receive"]);
    other.choose("allow", &["files"]);
    assert_eq!(answer_to(&mut other.asks((7, 1), 2, "b")), Answer::No);
}

/// They become a transfer of their own.
#[test]
fn what_waits_behind_a_file_that_breaks_off_may_still_come() {
    let computer = Computer::start(&[]);
    let other = computer.one_that_asks(0);
    other.offer_place((7, 0), 2, "a");
    let first = other.accept();
    other.offer_place((7, 1), 2, "b");
    other.sync();
    drop(first);
    drop(other.accept());
    wait_until("both have failed", || {
        let all = computer.transfers();
        all.iter().filter(|t| t["state"] == "failed").count() == 2
    });
    let newest = computer.wait_for("failed");
    assert_eq!(newest["restMayCome"], true);
    assert_eq!(answer_to(&mut other.asks((7, 0), 2, "a")), Answer::GoOn);
}

#[test]
fn a_new_job_is_welcome_after_a_cancel_also_if_it_looks_like_the_old_one() {
    let computer = Computer::start(&[]);
    let other = computer.one_that_asks(0);
    other.offer_place((7, 0), 2, "a");
    let mut stream = other.accept();
    computer.cancel(&computer.wait_for("running")["id"]);
    assert_eq!(answer_to(&mut stream), Answer::Nothing);
    other.offer_place((8, 0), 2, "b");
    arrives(other.accept());
    wait_until("only the new file", || computer.names() == ["b"]);
}

/// A sender that does not wait for the answer.
#[test]
fn a_file_right_behind_a_question_belongs_to_the_rest() {
    let computer = Computer::start(&[]);
    let other = computer.one_that_asks(0);
    other.offer_place((7, 0), 3, "a");
    arrives(other.accept());
    let mut stream = other.asks((7, 1), 2, "b");
    other.offer_place((7, 2), 2, "c");
    other.sync();
    assert_eq!(answer_to(&mut stream), Answer::GoOn);
    arrives(stream);
    arrives(other.accept());
    assert_eq!(computer.names(), ["a", "b", "c"]);
    let done = computer.wait_for("done");
    assert_eq!((&done["files"], &done["filesDone"]), (&json!(2), &json!(2)));
    let all = computer.transfers();
    let is_open = |t: &Value| t["state"] == "running" || t["state"] == "waiting";
    assert!(!all.iter().any(is_open), "{all:?}");
}

/// Else it could keep a processor busy.
#[test]
fn a_sender_cannot_talk_on_after_the_answer() {
    let computer = Computer::start(&[]);
    let other = computer.one_that_asks(0);
    let mut stream = other.asks((7, 0), 1, "a");
    let start = Instant::now();
    while stream.write_all(&[0; 1024]).is_ok() {
        assert!(start.elapsed() < Duration::from_secs(5), "it listens on");
    }
}

#[test]
fn a_file_before_a_later_one_does_not_count_as_saved() {
    let computer = Computer::start(&[]);
    let other = computer.one_that_asks(0);
    other.offer_place((7, 0), 2, "a");
    drop(other.accept());
    computer.wait_for("failed");
    other.offer_place((7, 1), 2, "b");
    arrives(other.accept());
    assert_eq!(answer_to(&mut other.asks((7, 0), 2, "a")), Answer::GoOn);
}

#[test]
fn what_was_stopped_after_a_break_does_not_go_on() {
    let computer = Computer::start(&[]);
    let other = computer.one_that_asks(0);
    let id = breaks_off(&computer, &other, 7);
    let count = computer.transfers().len();
    computer.cancel(&id);
    let stopped = computer.transfers().remove(0);
    assert_eq!(
        (&stopped["id"], &stopped["state"], &stopped["restMayCome"]),
        (&id, &json!("cancelled"), &json!(false))
    );
    for _ in 0..2 {
        assert_eq!(answer_to(&mut other.asks((7, 1), 2, "b")), Answer::No);
    }
    // Nor without a question.
    other.offer_place((7, 1), 3, "b");
    assert!(other.is_refused());
    assert_eq!(computer.transfers().len(), count);
    // The same files in a new job are welcome.
    for (place, name) in ["a", "b", "c"].into_iter().enumerate() {
        other.offer_place((8, place as i64), 3, name);
        arrives(other.accept());
    }
    computer.wait_for("done");
    assert_eq!(answer_to(&mut other.asks((7, 1), 2, "b")), Answer::No);
}

#[test]
fn what_was_stopped_before_a_break_does_not_go_on() {
    let computer = Computer::start(&[]);
    let mut other = computer.one_that_asks(0);
    other.offer_place((7, 0), 2, "a");
    let mut stream = other.accept();
    computer.cancel(&computer.wait_for("running")["id"]);
    assert_eq!(answer_to(&mut stream), Answer::Nothing);
    other.peer.connect_again(&computer.daemon);
    assert_eq!(answer_to(&mut other.asks((7, 0), 2, "a")), Answer::No);
    // And what is stopped after it went on.
    breaks_off(&computer, &other, 8);
    let mut stream = other.asks((8, 1), 2, "b");
    assert_eq!(answer_to(&mut stream), Answer::GoOn);
    computer.cancel(&computer.wait_for("running")["id"]);
    assert_eq!(answer_to(&mut stream), Answer::Nothing);
    assert_eq!(answer_to(&mut other.asks((8, 1), 2, "b")), Answer::No);
    // The partial file goes a moment later.
    wait_until("only the first file", || computer.names() == ["a"]);
}

#[test]
fn a_question_waits_for_the_old_try() {
    let computer = Computer::start(&[]);
    let other = computer.one_that_asks(0);
    let is_quiet = |stream: &mut Tls| {
        let limit = |ms| Some(Duration::from_millis(ms));
        stream.sock.set_read_timeout(limit(400)).expect("limit");
        assert_eq!(answer_to(stream), Answer::Nothing, "not yet");
        stream.sock.set_read_timeout(limit(8000)).expect("limit");
    };
    // It breaks off after all.
    other.offer_place((7, 0), 2, "a");
    let old = other.accept();
    let mut stream = other.asks((7, 0), 2, "a");
    is_quiet(&mut stream);
    drop(old);
    assert_eq!(answer_to(&mut stream), Answer::GoOn);
    arrives(stream);
    // It arrives after all.
    other.offer_place((7, 1), 2, "b");
    let old = other.accept();
    let mut stream = other.asks((7, 1), 1, "b");
    is_quiet(&mut stream);
    finish(old, b"1");
    assert_eq!(answer_to(&mut stream), Answer::IsHere);
    drop(stream); // as every sender does then
    wait_until("only these", || computer.names() == ["a", "b"]);
    // It is stopped while the question waits.
    other.offer_place((8, 0), 1, "c");
    let _old = other.accept();
    let mut stream = other.asks((8, 0), 1, "c");
    computer.cancel(&computer.wait_for("running")["id"]);
    assert_eq!(answer_to(&mut stream), Answer::Nothing);
    assert_eq!(answer_to(&mut other.asks((8, 0), 1, "c")), Answer::No);
}

/// The sender counts it once more behind the answer, and that may take longer than the limit for silence.
#[test]
fn a_folder_begins_again_as_a_whole() {
    let computer = Computer::start(&[("DESKWEAVE_PAYLOAD_TIMEOUT_MS", "3000")]);
    let other = computer.one_that_asks(0);
    let body = |is_question: bool| {
        json!({ "name": "photos", "entries": 1, "bytes": 1, "numberOfFiles": 1, "job": 7, "place": 0,
            "rest": is_question })
    };
    other.send(packet::TYPE_FOLDER, body(false), Some(-1));
    let mut stream = other.accept();
    stream.write_all(&file("x", b"1", 0)).expect("a part");
    drop(stream);
    computer.wait_for("failed");
    other.send(packet::TYPE_FOLDER, body(true), Some(-1));
    let mut stream = other.accept();
    assert_eq!(answer_to(&mut stream), Answer::GoOn);
    thread::sleep(Duration::from_secs(4));
    let all = [file("x", b"1", 0), b"E".to_vec()].concat();
    stream.write_all(&all).expect("all of it");
    stream.conn.send_close_notify();
    stream.flush().expect("send the end");
    assert!(is_confirmed(&mut stream));
    assert_eq!(computer.names(), ["photos"]);
}

#[test]
fn only_a_job_that_is_known_and_may_be_saved_goes_on() {
    let computer = Computer::start(&[]);
    let (mut other, third) = (computer.one_that_asks(0), computer.one_that_asks(1));
    // It was restarted, or it is the job of somebody else.
    assert_eq!(answer_to(&mut other.asks((7, 0), 2, "a")), Answer::No);
    breaks_off(&computer, &other, 7);
    assert_eq!(answer_to(&mut third.asks((7, 1), 2, "b")), Answer::No);
    assert_eq!(answer_to(&mut other.asks((6, 1), 2, "b")), Answer::No);
    // The right was taken away meanwhile.
    other.choose("deny", &["files"]);
    other.choose("allow", &["files"]);
    assert_eq!(answer_to(&mut other.asks((7, 1), 2, "b")), Answer::No);
    // It could not be saved here.
    let mut body = one_of(1, "big");
    (body["job"], body["place"]) = (json!(9), json!(0));
    other.send(packet::TYPE_SHARE, body, Some(i64::MAX));
    let _stream = other.accept();
    wait_until("it fails", || {
        computer.transfers()[0]["error"] == "the file is too big"
    });
    assert_eq!(computer.transfers()[0]["restMayCome"], false);
    assert_eq!(answer_to(&mut other.asks((9, 0), 1, "big")), Answer::No);
    assert_eq!(computer.names(), ["a"]);
}

#[test]
fn a_question_that_makes_no_sense_is_not_answered() {
    let computer = Computer::start(&[]);
    // One that does not list the name, and one that does not say which file it means.
    let (plain, other) = (computer.device(0), computer.one_that_asks(1));
    let question = |device: &Device, place: Value| {
        let mut body = one_of(1, "a");
        (body["job"], body["place"], body["rest"]) = (json!(7), place, json!(true));
        device.send(packet::TYPE_SHARE, body, Some(1));
        assert!(device.is_not_called());
    };
    question(&plain, json!(0));
    question(&other, json!(-1));
    question(&other, Value::Null);
    assert!(computer.transfers().is_empty());
    // For one that does not list it, a job is only a field that we do not know.
    plain.offer_place((7, 0), 1, "a");
    arrives(plain.accept());
    computer.wait_for("done");
}

fn three_files(computer: &Computer) -> [String; 3] {
    ["a", "b", "c"].map(|name| computer.file(name, name.repeat(LONG_PART).as_bytes()))
}

/// So long that the next file is not on its way before the break is seen.
const LONG_PART: usize = 4 << 20;

#[test]
fn the_rest_is_sent_after_a_break() {
    let computer = Computer::sending(&[]);
    let mut other = computer.one_that_asks(0);
    let files = three_files(&computer);
    let id = other.breaks_off_after_one(&files);
    let first = other.shares()[0].clone();
    assert_eq!(
        (first.body_i64("job"), first.body_i64("place")),
        (Some(first.id), Some(0))
    );
    let about = |p: &Packet| {
        let number = |key| p.body_i64(key).expect(key);
        assert_eq!(number("job"), first.id);
        let part = LONG_PART as i64;
        let bytes = number("totalPayloadSize");
        assert_eq!(bytes % part, 0);
        (number("place"), number("numberOfFiles"), bytes / part)
    };
    let question = other.question(0);
    assert_eq!(about(&question), (1, 2, 2), "only what is missing");
    // It breaks off before the answer, and the device is gone for a moment.
    drop(other.fetch(&question));
    other.hang_up();
    wait_until("it waits", || computer.transfer(id)["why"] == "away");
    let waiting = computer.transfer(id);
    assert_eq!(
        (&waiting["state"], &waiting["filesDone"]),
        (&json!("waiting"), &json!(1))
    );
    other.peer.connect_again(&computer.daemon);
    let mut stream = other.says(&other.question(0), 1);
    assert_eq!(stream.rest().0, "b".repeat(LONG_PART).as_bytes());
    wait_until("the third", || {
        other.shares().iter().any(|p| about(p).0 == 2)
    });
    let third = other.shares().pop().expect("it");
    assert_eq!((about(&third), third.body_bool("rest")), ((2, 2, 2), None));
    assert!(other.fetch(&third).rest().1);
    computer.wait_for_the_end(id);
    let done = computer.transfer(id);
    assert_eq!(
        (&done["filesDone"], &done["confirmed"], &done["error"]),
        (&json!(3), &json!(true), &Value::Null)
    );
    assert_eq!(done["bytesDone"], done["bytes"], "nothing counts twice");
    assert_eq!(done["unsure"], false);
}

#[test]
fn a_file_that_is_there_after_a_break_is_not_sent_again() {
    let computer = Computer::sending(&[]);
    let other = computer.one_that_asks(0);
    let files = three_files(&computer);
    let id = computer.send(&other.peer.id, &files[..2]);
    let mut stream = other.fetch(&other.share_number(0));
    // It is saved, but nobody hears that.
    stream.read(LONG_PART);
    drop(stream);
    let mut stream = other.fetch(&other.question(0));
    let Incoming(tls) = &mut stream;
    tls.conn.complete_io(&mut tls.sock).expect("handshake");
    stream.0.conn.send_close_notify();
    stream.0.flush().expect("it is here");
    let second = |p: &Packet| p.body_str("filename") == Some("b") && p.body_i64("place") == Some(1);
    let is_new = |p: &Packet| second(p) && p.body_i64("numberOfFiles") == Some(1);
    wait_until("the second", || other.shares().iter().any(is_new));
    let next = other.shares().into_iter().find(is_new).expect("it");
    assert_eq!(next.body_bool("rest"), None);
    assert!(other.fetch(&next).rest().1);
    computer.wait_for_the_end(id);
    assert_eq!(computer.transfer(id)["filesDone"], 2);
}

/// All of it has left, and then the device is gone.
#[test]
fn who_stops_a_job_that_waits_hears_that_one_file_may_be_there() {
    let computer = Computer::sending(&[]);
    let mut other = computer.one_that_asks(0);
    let files = three_files(&computer);
    let id = computer.send(&other.peer.id, &files[..1]);
    let mut stream = other.fetch(&other.share_number(0));
    stream.read(LONG_PART);
    wait_until("the end is out", || computer.transfer(id)["saving"] == true);
    drop(stream);
    other.hang_up();
    wait_until("it waits", || computer.transfer(id)["why"] == "away");
    computer.cancel(id);
    let stopped = computer.transfer(id);
    assert_eq!(
        (&stopped["state"], &stopped["why"]),
        (&json!("cancelled"), &json!("unanswered"))
    );
}

/// The last file of a job is there already, and nobody heard it.
#[test]
fn a_job_whose_last_file_is_there_already_is_done() {
    let computer = Computer::sending(&[]);
    let other = computer.one_that_asks(0);
    let id = computer.send(&other.peer.id, &three_files(&computer)[..1]);
    let mut stream = other.fetch(&other.share_number(0));
    stream.read(LONG_PART);
    drop(stream);
    let mut stream = other.fetch(&other.question(0));
    let Incoming(tls) = &mut stream;
    tls.conn.complete_io(&mut tls.sock).expect("handshake");
    tls.conn.send_close_notify();
    tls.flush().expect("it is here");
    computer.wait_for_the_end(id);
    let done = computer.transfer(id);
    assert_eq!(
        (&done["filesDone"], &done["confirmed"]),
        (&json!(1), &json!(true))
    );
}

#[test]
fn a_job_that_was_stopped_there_ends() {
    let computer = Computer::sending(&[]);
    let other = computer.one_that_asks(0);
    let files = three_files(&computer);
    let id = other.breaks_off_after_one(&files);
    let _stream = other.says(&other.question(0), 2);
    computer.wait_for_failure(id);
    let failed = computer.transfer(id);
    assert_eq!(
        (&failed["why"], &failed["filesDone"]),
        (&json!("stopped_there"), &json!(1))
    );
    assert_eq!(failed["unsure"], false, "only a part of the second left");
    let count = other.shares().len();
    thread::sleep(Duration::from_millis(2500));
    assert_eq!(other.shares().len(), count, "no question any more");
}

#[test]
fn what_waits_for_a_device_can_be_stopped_here() {
    let computer = Computer::sending(&[]);
    let mut other = computer.one_that_asks(0);
    let files = three_files(&computer);
    let id = other.goes_after_one(&files);
    wait_until("it waits", || computer.transfer(id)["why"] == "away");
    computer.cancel(id);
    let stopped = computer.transfer(id);
    assert_eq!(
        (&stopped["state"], &stopped["why"]),
        (&json!("cancelled"), &Value::Null)
    );
    other.peer.connect_again(&computer.daemon);
    thread::sleep(Duration::from_millis(2500));
    assert_eq!(other.shares().len(), 0, "of the new link");
    // Without the right it ends, too. Another device may still get files, or sending would be off.
    let _another = computer.device(1);
    let id = other.breaks_off_after_one(&files);
    drop(other.fetch(&other.question(0)));
    wait_until("it waits", || computer.transfer(id)["why"] == "away");
    computer
        .daemon
        .choose("deny", &other.peer.id.clone(), &["files"]);
    let error = computer.wait_for_failure(id);
    assert!(error.contains("no longer allowed"), "{error}");
}

/// Else the device would say that the rest may still come.
#[test]
fn who_is_there_hears_that_nothing_more_comes() {
    let computer = Computer::sending(&[]);
    let other = computer.one_that_asks(0);
    let files = three_files(&computer);
    let is_over = || {
        let packets = other.peer.packets.lock().expect("lock");
        let over = packets
            .iter()
            .filter(|p| p.packet_type == packet::TYPE_REST);
        over.count()
    };
    let id = other.breaks_off_after_one(&files);
    let behind = computer.send(&other.peer.id, &files);
    computer.cancel(behind);
    drop(other.fetch(&other.question(0)));
    assert_eq!(is_over(), 0, "that one had not begun");
    computer.cancel(id);
    wait_until("the word", || is_over() == 1);
}

#[test]
fn a_job_that_is_over_for_its_sender_does_not_wait() {
    let computer = Computer::start(&[]);
    let other = computer.one_that_asks(0);
    let id = breaks_off(&computer, &other, 7);
    other.send(packet::TYPE_REST, json!({}), None);
    wait_until("it hears it", || {
        let all = computer.transfers();
        let it = all.iter().find(|t| t["id"] == id).expect("it");
        it["restMayCome"] == false && it["state"] == "failed"
    });
    assert_eq!(answer_to(&mut other.asks((7, 1), 2, "b")), Answer::No);
}

#[test]
fn a_file_that_has_changed_is_not_sent_after_a_break() {
    let computer = Computer::sending(&[]);
    let mut other = computer.one_that_asks(0);
    let files = three_files(&computer);
    let id = other.goes_after_one(&files);
    // Until then the file may still be read, and would only be too short.
    wait_until("it waits", || computer.transfer(id)["why"] == "away");
    fs::write(&files[1], b"something else").expect("write");
    other.peer.connect_again(&computer.daemon);
    let error = computer.wait_for_failure(id);
    assert!(error.starts_with("'b': it has changed"), "{error}");
}

/// Nobody can compare each file in it, but how many there are, and their bytes.
#[test]
fn a_folder_goes_on_after_a_break_if_it_is_still_the_same() {
    let computer = Computer::sending(&[]);
    let mut other = computer.one_that_asks(0);
    let folder = computer.folder("photos", 2);
    let id = computer.send(&other.peer.id, &[&folder]);
    drop(other.fetch(&other.share_number(0)));
    let question = other.question(0);
    assert_eq!(question.packet_type, packet::TYPE_FOLDER);
    let mut stream = other.says(&question, 1);
    let (content, ended) = stream.rest();
    assert!(ended && content.ends_with(b"E"));
    computer.wait_for_the_end(id);
    assert_eq!(computer.transfer(id)["folders"], json!([]), "it has ended");

    other.peer.connect_again(&computer.daemon);
    let id = computer.send(&other.peer.id, &[&folder]);
    let share = other.share_number(0);
    fs::write(Path::new(&folder).join("one more"), b"1").expect("write");
    drop(other.fetch(&share));
    let error = computer.wait_for_failure(id);
    assert!(error.contains("it has changed"), "{error}");
}

/// Also if the question went out on a link that was ending already.
#[test]
fn a_job_does_not_wait_for_ever() {
    let limits = [
        ("DESKWEAVE_FILES_REST_WAIT_MS", "1000"),
        ("DESKWEAVE_PAYLOAD_TIMEOUT_MS", "3000"),
    ];
    for is_asked in [false, true] {
        let computer = Computer::sending(&limits);
        let mut other = computer.one_that_asks(0);
        let files = three_files(&computer);
        let id = if is_asked {
            let id = other.breaks_off_after_one(&files);
            other.question(0);
            other.hang_up();
            id
        } else {
            other.goes_after_one(&files)
        };
        let error = computer.wait_for_failure(id);
        assert!(error.contains("did not come back"), "{error}");
    }
}

/// The device decides when it answers. It must not get what was not there when somebody chose the folder.
#[test]
fn a_folder_that_changes_while_a_question_waits_is_not_sent() {
    let computer = Computer::sending(&[]);
    let other = computer.one_that_asks(0);
    let folder = computer.folder("photos", 2);
    let id = computer.send(&other.peer.id, &[&folder]);
    drop(other.fetch(&other.share_number(0)));
    let question = other.question(0);
    fs::write(Path::new(&folder).join("later"), b"secret").expect("write");
    let (content, ended) = other.says(&question, 1).rest();
    assert!(!ended && content.is_empty(), "{content:?}");
    let error = computer.wait_for_failure(id);
    assert!(error.contains("it has changed"), "{error}");
    wait_until("nothing more comes", || {
        let packets = other.peer.packets.lock().expect("lock");
        packets.iter().any(|p| p.packet_type == packet::TYPE_REST)
    });
}

/// The next question comes soon on the new link, and not after the long pause that the old one had by then.
#[test]
fn a_link_that_is_replaced_while_a_question_waits_begins_anew() {
    let computer = Computer::sending(&[]);
    let mut other = computer.one_that_asks(0);
    let files = three_files(&computer);
    let id = other.breaks_off_after_one(&files);
    for n in 0..2 {
        drop(other.fetch(&other.question(n)));
    }
    let waiting = other.fetch(&other.question(2));
    other.peer.connect_again(&computer.daemon);
    let start = Instant::now();
    drop(waiting);
    other.question(0);
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "{:?}",
        start.elapsed()
    );
    computer.cancel(id);
}

/// It is there, and takes each question, but says nothing.
#[test]
fn who_never_answers_is_asked_more_and_more_rarely() {
    let computer = Computer::sending(&[]);
    let mut other = computer.one_that_asks(0);
    let folder = computer.folder("photos", 2);
    let id = computer.send(&other.peer.id, &[&folder]);
    drop(other.fetch(&other.share_number(0)));
    let pause_before = |other: &Device, n: usize| {
        let start = Instant::now();
        drop(other.fetch(&other.question(n)));
        start.elapsed()
    };
    let first = pause_before(&other, 0);
    // It is not counted again before the next questions, or this would end it here.
    let new = Path::new(&folder).join("one more");
    fs::write(&new, b"1").expect("write");
    let next = [1, 2].map(|n| pause_before(&other, n));
    let seconds = Duration::from_secs;
    assert!(first < seconds(2), "at once: {first:?}");
    assert!((seconds(1)..seconds(3)).contains(&next[0]), "{next:?}");
    assert!((seconds(3)..seconds(6)).contains(&next[1]), "{next:?}");
    // With a new link it does not wait for the rest of the long pause, and it is counted.
    let start = Instant::now();
    other.peer.connect_again(&computer.daemon);
    let error = computer.wait_for_failure(id);
    assert!(error.contains("it has changed"), "{error}");
    assert!(start.elapsed() < seconds(5), "{:?}", start.elapsed());
}

/// For tests that need many questions.
const SHORT_PAUSE: (&str, &str) = ("DESKWEAVE_FILES_REST_PAUSE_MS", "10");

/// A firewall here, as today. The device lists that we may ask.
#[test]
fn a_first_file_that_nobody_fetches_does_not_wait() {
    let computer = Computer::sending(&[SHORT_LIMIT]);
    let other = computer.one_that_asks(0);
    let id = computer.send(&other.peer.id, &three_files(&computer));
    let error = computer.wait_for_failure(id);
    assert!(error.contains("did not fetch"), "{error}");
    assert_eq!(other.shares().len(), 1);
}

#[test]
fn only_a_file_that_breaks_off_counts_as_a_break() {
    let computer = Computer::sending(&[SHORT_PAUSE]);
    let other = computer.one_that_asks(0);
    let files = three_files(&computer);
    let id = other.breaks_off_after_one(&files);
    // More questions without an answer than it may break off.
    for n in 0..12 {
        drop(other.fetch(&other.question(n)));
    }
    // And more breaks than that, but with a file that arrives in between.
    let mut n = 12;
    for _ in 0..8 {
        drop(other.says(&other.question(n), 1));
        n += 1;
    }
    assert!(other.says(&other.question(n), 1).rest().1);
    let third =
        |p: &Packet| p.body_str("filename") == Some("c") && p.body_i64("numberOfFiles") == Some(2);
    wait_until("the third", || other.shares().iter().any(third));
    drop(other.fetch(&other.shares().into_iter().find(third).expect("it")));
    for _ in 0..8 {
        n += 1;
        drop(other.says(&other.question(n), 1));
    }
    assert!(other.says(&other.question(n + 1), 1).rest().1);
    computer.wait_for_the_end(id);
    let done = computer.transfer(id);
    assert_eq!(
        (&done["filesDone"], &done["bytesDone"]),
        (&json!(3), &done["bytes"])
    );
}

/// Questions without an answer do not make it longer.
#[test]
fn the_time_to_wait_begins_with_the_break() {
    let limit = ("DESKWEAVE_FILES_REST_WAIT_MS", "1500");
    let computer = Computer::sending(&[SHORT_PAUSE, limit]);
    let other = computer.one_that_asks(0);
    let id = other.breaks_off_after_one(&three_files(&computer));
    let (start, mut n) = (Instant::now(), 0);
    while computer.transfer(id)["state"] != "failed" {
        let asks = |p: &Packet| p.body_bool("rest") == Some(true);
        if let Some(question) = other.shares().into_iter().filter(asks).nth(n) {
            drop(other.fetch(&question));
            n += 1;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "after {n} questions"
        );
    }
    assert_eq!(computer.transfer(id)["why"], "stayed_away");
    assert!(n > 2, "{n}");
}

/// All of the file has left, and the device says nothing any more, on a link that is gone.
#[test]
fn a_lost_answer_is_asked_for() {
    let computer = Computer::sending(&[SHORT_LIMIT, SHORT_PAUSE]);
    let mut other = computer.one_that_asks(0);
    let id = computer.send(&other.peer.id, &three_files(&computer)[..1]);
    let mut stream = other.fetch(&other.share_number(0));
    stream.0.read_to_end(&mut Vec::new()).expect("the end");
    other.peer.connect_again(&computer.daemon);
    let question = other.question(0);
    // Nobody knows before the answer, so who stops it now hears that.
    computer.cancel(id);
    assert_eq!(computer.transfer(id)["why"], "unanswered");
    drop((stream, question));
}

/// It was changed for an older version meanwhile, and that one cannot say whether somebody stopped the job.
#[test]
fn a_device_that_cannot_be_asked_any_more_ends_the_job() {
    let computer = Computer::sending(&[]);
    let mut other = computer.one_that_asks(0);
    let id = other.goes_after_one(&three_files(&computer));
    other
        .peer
        .lists
        .incoming
        .retain(|t| *t != packet::TYPE_REST);
    other.peer.connect_again(&computer.daemon);
    computer.wait_for_failure(id);
    assert_eq!(other.shares().len(), 0);
}

/// Each time it takes the file again, and none arrives.
#[test]
fn a_device_that_breaks_off_again_and_again_gets_nothing_more() {
    let computer = Computer::sending(&[]);
    let other = computer.one_that_asks(0);
    let files = three_files(&computer);
    let id = other.breaks_off_after_one(&files);
    let mut count = 0;
    while computer.transfer(id)["state"] != "failed" {
        let asked = Instant::now();
        drop(other.says(&other.question(count), 1));
        count += 1;
        wait_until("one more, or the end", || {
            let asks = |p: &Packet| p.body_bool("rest") == Some(true);
            let more = other.shares().into_iter().filter(asks).count() > count;
            more || computer.transfer(id)["state"] == "failed"
        });
        let is_over = computer.transfer(id)["state"] == "failed";
        assert!(is_over || asked.elapsed() > Duration::from_millis(1500));
    }
    assert_eq!(count, 10);
    let failed = computer.transfer(id);
    assert_eq!(
        (&failed["why"], &failed["unsure"]),
        (&json!("breaks_off"), &json!(false))
    );
}

/// The device has one file, says so when it is asked, and only a part of the next one leaves.
#[test]
fn a_doubt_ends_when_the_file_is_there() {
    let computer = Computer::sending(&[SHORT_PAUSE]);
    let other = computer.one_that_asks(0);
    let id = computer.send(&other.peer.id, &three_files(&computer)[..2]);
    let mut first = other.fetch(&other.share_number(0));
    first.read(LONG_PART);
    drop(first);
    let question = other.question(0);
    assert_eq!(computer.transfer(id)["unsure"], true, "it waits");
    let mut stream = other.fetch(&question);
    let Incoming(tls) = &mut stream;
    tls.conn.complete_io(&mut tls.sock).expect("handshake");
    tls.conn.send_close_notify();
    tls.flush().expect("it is here");
    let is_second =
        |p: &Packet| (p.body_i64("place"), p.body_i64("numberOfFiles")) == (Some(1), Some(1));
    wait_until("the second", || other.shares().iter().any(is_second));
    let second = other.shares().into_iter().find(is_second).expect("it");
    other.fetch(&second).read(1);
    let _stream = other.says(&other.question(1), 2);
    computer.wait_for_failure(id);
    let failed = computer.transfer(id);
    assert_eq!(
        (&failed["filesDone"], &failed["unsure"]),
        (&json!(1), &json!(false))
    );
}

#[test]
fn the_last_of_three_can_be_in_doubt() {
    let computer = Computer::sending(&[SHORT_PAUSE]);
    let other = computer.one_that_asks(0);
    let id = computer.send(&other.peer.id, &three_files(&computer));
    for n in 0..2 {
        assert!(other.fetch(&other.share_number(n)).rest().1);
    }
    let mut third = other.fetch(&other.share_number(2));
    third.0.read_to_end(&mut Vec::new()).expect("the end");
    drop(third);
    let _stream = other.says(&other.question(0), 2);
    computer.wait_for_failure(id);
    let failed = computer.transfer(id);
    assert_eq!(
        (&failed["filesDone"], &failed["unsure"]),
        (&json!(2), &json!(true))
    );
}

/// Nobody waits for its answer. So there is no doubt left when the next file goes.
#[test]
fn a_phone_leaves_no_doubt_about_the_file_before() {
    let computer = Computer::sending(&[SHORT_LIMIT]);
    let phone = computer.phone(0);
    let id = computer.send(&phone.peer.id, &three_files(&computer)[..2]);
    assert!(phone.fetch(&phone.share_number(0)).rest().1);
    phone.fetch(&phone.share_number(1)).read(1);
    computer.wait_for_failure(id);
    let failed = computer.transfer(id);
    assert_eq!(
        (&failed["filesDone"], &failed["unsure"]),
        (&json!(1), &json!(false))
    );
}

/// It is deleted there, but not if the stop comes too late.
#[test]
fn a_folder_that_is_stopped_while_it_is_saved_may_be_there() {
    let computer = Computer::sending(&[]);
    let other = computer.one_that_asks(0);
    let folder = computer.folder("photos", 2);
    let id = computer.send(&other.peer.id, &[&folder]);
    let mut stream = other.fetch(&other.share_number(0));
    stream.0.read_to_end(&mut Vec::new()).expect("the end");
    wait_until("only the answer is missing", || {
        computer.transfer(id)["saving"] == true
    });
    assert_eq!(computer.transfer(id)["unsure"], false, "it can be stopped");
    computer.cancel(id);
    let stopped = computer.transfer(id);
    assert_eq!(
        [&stopped["state"], &stopped["unsure"], &stopped["why"]],
        [&json!("cancelled"), &json!(true), &json!("unanswered")]
    );
}

/// It had left as a whole, but the device has asked for it once more.
#[test]
fn what_begins_again_is_not_there_yet() {
    for is_folder in [false, true] {
        let computer = Computer::sending(&[SHORT_PAUSE]);
        let other = computer.one_that_asks(0);
        let mut path = three_files(&computer)[0].clone();
        if is_folder {
            let folder = computer.folder("photos", 0);
            fs::copy(path, Path::new(&folder).join("a")).expect("copy");
            path = folder;
        }
        let id = computer.send(&other.peer.id, &[&path]);
        let mut stream = other.fetch(&other.share_number(0));
        stream.0.read_to_end(&mut Vec::new()).expect("the end");
        drop(stream);
        let mut stream = other.says(&other.question(0), 1);
        stream.read(1);
        assert_eq!(computer.transfer(id)["saving"], false, "{is_folder}");
        drop(stream);
        let _stream = other.says(&other.question(1), 2);
        computer.wait_for_failure(id);
        assert_eq!(computer.transfer(id)["unsure"], false, "{is_folder}");
    }
}

/// All of it has left, nobody said that it is saved, and then the job ends for one of these reasons.
#[test]
fn who_sends_hears_that_one_more_may_be_there() {
    let limit = ("DESKWEAVE_FILES_REST_WAIT_MS", "1500");
    for end in ["stopped_there", "stayed_away", "breaks_off", "changed"] {
        for is_folder in [false, true] {
            let limits = [SHORT_PAUSE, limit];
            let waits = usize::from(end == "stayed_away");
            let computer = Computer::sending(&limits[..=waits]);
            let mut other = computer.one_that_asks(0);
            let path = match is_folder {
                true => computer.folder("photos", 2),
                false => computer.file("a", b"1"),
            };
            let id = computer.send(&other.peer.id, &[&path]);
            let takes_all = |mut stream: Incoming| {
                let ended = stream.0.read_to_end(&mut Vec::new());
                ended.expect("the end");
                stream
            };
            let stream = takes_all(other.fetch(&other.share_number(0)));
            if ["stayed_away", "changed"].contains(&end) {
                other.hang_up();
            }
            drop(stream);
            match end {
                "stopped_there" => drop(other.says(&other.question(0), 2)),
                "breaks_off" => {
                    for n in 0..10 {
                        drop(takes_all(other.says(&other.question(n), 1)));
                    }
                }
                "changed" => {
                    wait_until("it waits", || computer.transfer(id)["why"] == "away");
                    let changed = Path::new(&path);
                    let one_more = changed.join("one more");
                    let changed = if is_folder { &one_more } else { changed };
                    fs::write(changed, b"something else").expect("write");
                    other.peer.connect_again(&computer.daemon);
                }
                _ => {}
            }
            computer.wait_for_failure(id);
            let failed = computer.transfer(id);
            assert_eq!(
                (&failed["why"], &failed["filesDone"], &failed["unsure"]),
                (&json!(end), &json!(0), &json!(true)),
                "{is_folder}"
            );
        }
    }
}

/// How a sender ends the connection after the last byte.
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    /// It says goodbye, and reads until the other side does.
    Goodbye,
    /// It says goodbye and closes, with something unread. The system makes a reset of that.
    HangsUp,
    /// Without the goodbye of TLS, as a program that is ended.
    Close,
    /// It still listens.
    Half,
    Reset,
}
const ENDS: [End; 5] = [
    End::Goodbye,
    End::HangsUp,
    End::Close,
    End::Half,
    End::Reset,
];

/// Sends the content and ends like this. Returns what is still open.
fn end_like(sender: &Device, content: &[u8], end: End) -> Option<Tls> {
    let mut stream = sender.accept();
    // So slowly that who waits for the answer hears that the other side is busy.
    let (first, rest) = content.split_at(content.len() / 2);
    stream.write_all(first).expect("send content");
    stream.flush().expect("flush");
    thread::sleep(Duration::from_millis(50));
    stream.write_all(rest).expect("send content");
    if [End::Goodbye, End::HangsUp].contains(&end) {
        stream.conn.send_close_notify();
    }
    stream.flush().expect("flush");
    if end == End::Goodbye {
        let _ = stream.read_to_end(&mut Vec::new());
        return None;
    }
    // What nobody has read yet goes with a reset, whoever sends it.
    wait_until("all is read", || {
        let newest = &sender.computer.transfers()[0];
        let is_folder = newest["bytes"].is_null();
        let is_over = ["done", "failed"].map(|state| newest["state"] == state);
        is_folder || newest["bytesDone"] == content.len() || is_over.contains(&true)
    });
    if end == End::Half {
        let half = stream.sock.shutdown(std::net::Shutdown::Write);
        half.expect("half closed");
        return Some(stream);
    }
    if end == End::Reset {
        let socket = socket2::SockRef::from(&stream.sock);
        socket.set_linger(Some(Duration::ZERO)).expect("a reset");
    }
    None
}

/// A Weave that lists no answer for a file, as before 0.2.4.
fn older(computer: &Computer, n: u16) -> Device<'_> {
    let mut lists = common::capabilities();
    lists.outgoing.retain(|t| *t != packet::TYPE_SAVED);
    computer.device_that_lists(n, lists)
}

/// All bytes are here, so the file is, too: of a phone and KDE Connect, of an older Weave, and of one that waits for
/// the answer, also if it does not.
#[test]
fn a_file_arrives_however_its_sender_ends() {
    for who in ["phone", "older", "weave"] {
        let computer = Computer::start(&[("DESKWEAVE_FILES_FOLDER_WAIT_MS", "30")]);
        let sender = match who {
            "phone" => computer.phone(0),
            "older" => older(&computer, 0),
            _ => computer.device(0),
        };
        let mut expected = Vec::new();
        let mut arrives = |name: String, content: &[u8]| {
            wait_until(&format!("{who}: {name}"), || computer.has(&name));
            assert_eq!(computer.wait_for("done")["filesDone"], 1, "{who}: {name}");
            assert_eq!(computer.content(&name), content, "{who}: {name}");
            expected.push(name);
        };
        for end in ENDS {
            let name = format!("{end:?}");
            sender.announce(&name, 5);
            let _open = end_like(&sender, b"hello", end);
            arrives(name, b"hello");
        }
        // Without a port it needs no connection at all.
        sender.announce("empty", 0);
        arrives("empty".to_owned(), b"");
        for end in ENDS.into_iter().filter(|_| who == "weave") {
            let name = format!("empty {end:?}");
            let body = json!({ "filename": &name, "numberOfFiles": 1 });
            sender.send(packet::TYPE_SHARE, body, Some(0));
            let _open = end_like(&sender, b"", end);
            arrives(name, b"");
        }
        expected.sort();
        assert_eq!(computer.names(), expected, "{who}");
    }
}

/// One byte is missing.
#[test]
fn a_part_of_a_file_does_not_arrive_however_its_sender_ends() {
    let computer = Computer::start(&[("DESKWEAVE_FILES_FOLDER_WAIT_MS", "30")]);
    let (phone, weave) = (computer.phone(0), computer.device(1));
    for (who, sender) in [("phone", &phone), ("weave", &weave)] {
        for end in ENDS {
            let name = format!("{who} {end:?}");
            sender.announce(&name, 5);
            let _open = end_like(sender, b"hell", end);
            wait_until(&name, || computer.transfers()[0]["state"] == "failed");
            computer.wait_until_empty();
        }
    }
}

/// Nobody has said how large it is, so its goodbye counts, and a reset stops it. That was so before a file had an answer.
#[test]
fn a_folder_needs_the_goodbye_of_its_sender() {
    let computer = Computer::start(&[]);
    let (weave, older) = (computer.device(0), older(&computer, 1));
    let all = [file("x", b"1", 0), b"E".to_vec()].concat();
    for (who, sender) in [("older", &older), ("weave", &weave)] {
        for end in [End::Goodbye, End::Close, End::Half, End::Reset] {
            let name = format!("{who} {end:?}");
            sender.announce_folder(&name, json!({ "entries": 1, "bytes": 1 }), -1);
            let _open = end_like(sender, &all, end);
            let is_kept = end == End::Goodbye;
            let state = if is_kept { "done" } else { "failed" };
            wait_until(&name, || computer.transfers()[0]["state"] == state);
            assert_eq!(computer.has(&name), is_kept, "{name}");
        }
    }
}
