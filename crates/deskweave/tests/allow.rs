// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: shared/test/consent.test.js,
// shared/test/modules.js, shared/test/lazy-features.js

//! What each paired device may use: `allow`, `deny`, and the switches of older versions.

#![cfg(all(feature = "clipboard", feature = "files"))]

mod common;

use std::fs;
use std::io::{BufRead as _, ErrorKind, Read as _, Write as _};
use std::net::{TcpListener, UdpSocket};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use common::peer::{RawLinkPeer, make_cert_with_cn, raw_server_cfg, write_trusted};
use common::{DaemonGuard, DaemonOptions, capabilities, wait_until};
use deskweave::number;
use deskweave::packet::{self, Packet};
use deskweave_core::ipc::ErrorCode;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::TlsAcceptor;

const ID: &str = "0123456789abcdef0123456789abcdef";
const OTHER: &str = "fedcba9876543210fedcba9876543210";

fn call(d: &DaemonGuard, cmd: &str, args: Value) -> Result<Value, (ErrorCode, String)> {
    let answer = d.ipc_call(cmd, args.as_object().expect("an object").clone());
    let error = answer.error.map(|e| (e.code, e.message));
    answer.result.ok_or_else(|| error.expect("an error"))
}

fn choose(d: &DaemonGuard, verb: &str, id: &str, words: &[&str]) -> Value {
    let args = json!({ "id": id, "features": words });
    call(d, verb, args).expect("a result")
}

fn fails(d: &DaemonGuard, verb: &str, args: Value) -> (ErrorCode, String) {
    call(d, verb, args).expect_err("it must fail")
}

/// What an identity of ours says that we take and send, without `ping` and the colour, which are always there.
fn lists(identity: &Packet) -> (Vec<String>, Vec<String>) {
    let list = |name| {
        let mut all = identity.body_string_list(name);
        for always in [packet::TYPE_PING, packet::TYPE_COLOUR, number::CAPABILITY] {
            assert!(all.contains(&always.to_owned()));
            all.retain(|t| t != always);
        }
        all
    };
    (list("incomingCapabilities"), list("outgoingCapabilities"))
}

fn state(d: &DaemonGuard, id: &str) -> String {
    let list = call(d, "features", json!({})).expect("features");
    let mut all = list["features"].as_array().expect("list").iter();
    let entry = all.find(|e| e["id"] == id).expect("an entry");
    entry["state"].as_str().expect("state").to_owned()
}

const NOTHING: (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());

#[test]
fn each_device_sees_only_what_it_may_use() {
    let d = DaemonGuard::start(DaemonOptions::default());
    let cert = make_cert_with_cn(ID);
    let mut one = RawLinkPeer::connect(&d, ID, "One", capabilities(), cert);
    assert_eq!(lists(&one.listed), NOTHING, "a stranger");
    one.pair(&d);
    assert!(!one.is_closed(), "pairing changes nothing");
    assert_eq!(
        d.find_device(ID).expect("it")["features"]["clipboard-send"],
        "off"
    );
    let mut other = RawLinkPeer::connect_and_pair(&d, OTHER, "Other");

    choose(&d, "allow", ID, &["clipboard"]);
    wait_until("the link ends", || one.is_closed());
    one.connect_again(&d);
    let clipboard = [
        packet::TYPE_CLIPBOARD,
        packet::TYPE_CLIPBOARD_CONNECT,
        packet::TYPE_CLIPBOARD_FILE,
    ]
    .map(str::to_owned)
    .to_vec();
    assert_eq!(lists(&one.listed), (clipboard.clone(), clipboard));

    let entry = choose(&d, "allow", OTHER, &["files"]);
    assert_eq!(entry["id"], OTHER);
    assert_eq!(
        (
            &entry["features"]["files-send"],
            &entry["features"]["clipboard-send"]
        ),
        (&json!("on"), &json!("off"))
    );
    other.connect_again(&d);
    let (share, folder) = (packet::TYPE_SHARE, packet::TYPE_FOLDER);
    let saved = packet::TYPE_SAVED;
    let incoming = [
        share,
        packet::TYPE_SHARE_UPDATE,
        folder,
        saved,
        packet::TYPE_REST,
    ]
    .map(str::to_owned)
    .to_vec();
    let outgoing = [share, folder, saved, packet::TYPE_REST]
        .map(str::to_owned)
        .to_vec();
    assert_eq!(lists(&other.listed), (incoming, outgoing));

    // A device keeps its link while another one changes, and when nothing changes for it.
    choose(&d, "allow", ID, &["clipboard"]);
    choose(&d, "deny", ID, &["files", "notifications"]);
    thread::sleep(Duration::from_millis(1500));
    assert!(!one.is_closed() && !other.is_closed());

    choose(&d, "deny", ID, &["clipboard"]);
    wait_until("the link ends", || one.is_closed());
    one.connect_again(&d);
    assert_eq!(lists(&one.listed), NOTHING);
    assert!(!other.is_closed());
    assert_eq!(state(&d, "clipboard-send"), "off");
    assert_eq!(state(&d, "files-receive"), "on", "for the other device");
}

/// The rest of TwinDesk's rules for a choice: what is wrong changes nothing.
#[test]
fn a_wrong_request_changes_nothing() {
    let d = DaemonGuard::start(DaemonOptions::default());
    let cert = make_cert_with_cn(ID);
    let peer = RawLinkPeer::connect(&d, ID, "One", capabilities(), cert);
    d.wait_for_link(ID);
    let files = json!({ "id": ID, "features": ["files"] });
    for verb in ["allow", "deny"] {
        let expected = (ErrorCode::BadState, "not paired".to_owned());
        assert_eq!(fails(&d, verb, files.clone()), expected);
        for words in [&["files"][..], &[]] {
            let out = d.run_cli(&[&[verb, "one"], words].concat());
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(stderr, "error: not paired\n", "by its name");
        }
    }
    peer.pair(&d);
    // A stranger can take any name.
    let (cert, key) = make_cert_with_cn(OTHER);
    let _stranger = common::until_some("a link", || {
        let cert = (cert.clone(), key.clone_key());
        RawLinkPeer::try_connect(&d, OTHER, "One", capabilities(), cert)
    });
    d.wait_for_link(OTHER);
    d.choose("deny", "one", &["files"]);
    for (args, code, says) in [
        (json!({ "features": ["files"] }), ErrorCode::BadArgs, "'id'"),
        (json!({ "id": ID }), ErrorCode::BadArgs, "clipboard, files"),
        (
            json!({ "id": ID, "features": [] }),
            ErrorCode::BadArgs,
            "clipboard, files",
        ),
        (
            json!({ "id": ID, "features": "files" }),
            ErrorCode::BadArgs,
            "clipboard, files",
        ),
        (
            json!({ "id": ID, "features": ["files", 1] }),
            ErrorCode::BadArgs,
            "clipboard, files",
        ),
        (
            json!({ "id": ID, "features": ["files", "x"] }),
            ErrorCode::NotFound,
            "'x'",
        ),
        (
            json!({ "id": ID, "features": ["files", "mdns"] }),
            ErrorCode::BadArgs,
            "'mdns'",
        ),
        (
            json!({ "id": "f".repeat(32), "features": ["files"] }),
            ErrorCode::NotFound,
            "device",
        ),
    ] {
        for verb in ["allow", "deny"] {
            let error = fails(&d, verb, args.clone());
            assert!(
                error.0 == code && error.1.contains(says),
                "{args}: {error:?}"
            );
        }
    }
    assert_eq!(d.saved_choice(ID), json!([]));
    let out = d.run_cli(&["deny", ID]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("one or more of: clipboard, files"),
        "{stderr}"
    );

    // Double ones are saved once.
    let twice = ["files", "files-send", "files"];
    choose(&d, "allow", ID, &twice);
    assert_eq!(d.saved_choice(ID), json!(["files-receive", "files-send"]));
    choose(&d, "allow", ID, &twice);
    choose(&d, "deny", ID, &["files-send"]);
    assert_eq!(d.saved_choice(ID), json!(["files-receive"]));
}

/// Our lists are out already, but the link is not there yet, so there is none to close.
#[test]
fn a_change_while_a_link_starts_is_not_lost() {
    let tmp = DaemonGuard::new_temp();
    let data = tmp.path().join("data");
    let (cert, key) = write_trusted(&data, ID, "desktop", Some(json!(["files-send"])));
    let d = DaemonGuard::start_in(tmp, DaemonOptions::default());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let config = raw_server_cfg(cert.clone(), key.clone_key());
    runtime.block_on(async {
        let mut tcp = TcpStream::connect(("127.0.0.1", d.tcp_port))
            .await
            .expect("connect");
        let plain = Packet::connection_identity(ID, "Peer", None);
        tcp.write_all(&packet::encode(&plain)).await.expect("write");
        let mut tls = BufReader::new(TlsAcceptor::from(config).accept(tcp).await.expect("tls"));
        let mut line = Vec::new();
        tls.read_until(b'\n', &mut line)
            .await
            .expect("their identity");
        let old = packet::decode(&line).expect("an identity");
        assert_eq!(lists(&old).0, [""; 0]);

        choose(&d, "allow", ID, &["files-receive"]);
        let ours = Packet::encrypted_identity(ID, "Peer", "desktop", &capabilities());
        tls.write_all(&packet::encode(&ours)).await.expect("write");
        tls.flush().await.expect("flush");
        d.wait_for_link(ID);
        // It has the old lists, so it ends a moment later.
        let end = tls.read_to_end(&mut line);
        let end = tokio::time::timeout(Duration::from_secs(3), end).await;
        let _ = end.expect("the link ends");
    });
    let mut peer = common::until_some("a new link", || {
        RawLinkPeer::try_connect(
            &d,
            ID,
            "Peer",
            capabilities(),
            (cert.clone(), key.clone_key()),
        )
    });
    assert!(
        lists(&peer.listed)
            .0
            .contains(&packet::TYPE_SHARE.to_owned())
    );

    d.wait_for_link(ID);

    // Paired again on the same link: that one was made for the choice of before.
    assert!(d.run_cli(&["unpair", ID]).status.success());
    wait_until("nothing runs any more", || {
        state(&d, "files-receive") == "off"
    });
    // The look a second after the first change may end this link, too. Then it has ended already below.
    peer.pair(&d);
    assert_eq!(d.saved_choice(ID), json!([]), "it starts with nothing");
    choose(&d, "allow", ID, &["files"]);
    wait_until("the link ends", || peer.is_closed());
    peer.connect_again(&d);
    assert!(
        lists(&peer.listed)
            .0
            .contains(&packet::TYPE_SHARE.to_owned())
    );
}

/// The device whose link was closed is called, and again if it does not come. One that is back is not.
#[test]
fn the_device_is_called_after_a_change_until_it_is_back() {
    let ear = UdpSocket::bind(("127.0.0.1", 0)).expect("bind");
    ear.set_read_timeout(Some(Duration::from_millis(2500)))
        .expect("timeout");
    let d = DaemonGuard::start(DaemonOptions {
        discovery_targets: ear.local_addr().expect("address").to_string(),
        ..DaemonOptions::default()
    });
    let mut peer = RawLinkPeer::connect_and_pair(&d, ID, "One");
    let hears = || match ear.recv(&mut [0; 8192]) {
        Ok(_) => true,
        Err(e) if [ErrorKind::WouldBlock, ErrorKind::TimedOut].contains(&e.kind()) => false,
        Err(e) => panic!("{e}"),
    };
    // What it says at its start is over when it is silent for this long.
    while hears() {}

    let start = Instant::now();
    choose(&d, "allow", ID, &["files"]);
    assert!(hears());
    let wait = start.elapsed();
    assert!(
        wait >= Duration::from_millis(1100),
        "a phone needs the pause: {wait:?}"
    );
    // Who has not noticed yet that the link ended does not listen to that.
    assert!(hears() || hears(), "once more");
    assert!(!hears(), "and then not soon");

    peer.connect_again(&d);
    // The daemon calls 1.1 s after the change. On a slow computer the device can be back later than
    // that, and then it is rightly called: such a try tells nothing.
    let last = ["deny", "allow", "deny", "allow", "deny"]
        .iter()
        .find(|verb| {
            thread::sleep(Duration::from_millis(500)); // the daemon takes one call in this time
            let start = Instant::now();
            choose(&d, verb, ID, &["files-send"]);
            peer.connect_again(&d);
            let is_in_time = start.elapsed() < Duration::from_millis(1100);
            assert!(!(hears() && is_in_time), "it is back by itself");
            is_in_time
        });
    let last = last.expect("this computer is too slow for this test");
    choose(&d, last, ID, &["files-send"]);
    assert!(!hears() && !peer.is_closed(), "nothing has changed");

    // It ends the link itself, maybe for new lists, and a firewall here may stop its announcement.
    let start = Instant::now();
    drop(peer);
    assert!(hears() || hears());
    let wait = start.elapsed();
    let its_turn = Duration::from_millis(1100);
    assert!(wait >= 2 * its_turn, "it goes first: {wait:?}");
    assert!(!hears(), "once");
    let cert = make_cert_with_cn(OTHER);
    drop(RawLinkPeer::connect(
        &d,
        OTHER,
        "Other",
        capabilities(),
        cert,
    ));
    assert!(!hears(), "a stranger is not called");
}

/// The other side can believe in the dead link for a minute, and does not listen to us before. And a
/// link can end without a word from there: here by an error, after sleep by a timeout.
#[test]
fn a_lost_device_is_called_more_than_once() {
    let (d, mut peer, ear) = lost_device();
    // Each connection to it needs seconds until it fails, and the calls come at their times all the same.
    let address = ear.local_addr().expect("address");
    let _silent = TcpListener::bind(address).expect("listen");
    // It is back and lost again: this loss has its own calls, and those for the first one end.
    peer.connect_again(&d);
    thread::sleep(Duration::from_millis(2500));
    lose(&peer);
    // The third is due after 14.5 s. If the second connection held it up, it would come after 19.
    assert_eq!(calls_within(17, &ear), 3);
}

/// It can say so only once, and just then a firewall there keeps our own call waiting.
#[test]
fn a_lost_device_that_says_where_it_is_during_our_call_is_heard() {
    let (d, mut peer, ear) = lost_device();
    let _waiting = next_call(&d, &mut peer, &ear);
    let there = says_where_it_is(&d, ID);
    wait_until("a call to where it is", || there.accept().is_ok());
}

/// Our call to its last address does not name it, and so is weaker than any that does. That is not true of our next one.
#[test]
fn a_lost_device_that_calls_during_two_calls_of_ours_is_refused_by_the_stronger_one() {
    // The daemon has the lower ID.
    let id = &"z".repeat(32);
    let (d, mut peer, ear) = lost(id);
    for _ in 0..5 {
        let _nameless = next_call(&d, &mut peer, &ear);
        let start = Instant::now();
        let there = says_where_it_is(&d, id);
        let mut named = None;
        wait_until("a call to where it is", || {
            named = there.accept().ok();
            named.is_some()
        });
        let mut its_call =
            std::net::TcpStream::connect(("127.0.0.1", d.tcp_port)).expect("connect");
        let target = Some((d.device_id.as_str(), 8));
        let identity = Packet::connection_identity(id, "One", target);
        let sent = its_call.write_all(&packet::encode(&identity));
        sent.expect("send");
        let was_taken = matches!(its_call.read(&mut [0; 1]), Ok(1));
        // Our call counts for one window. Slower tells nothing.
        if start.elapsed() < deskweave::limits::RATE_LIMIT_WINDOW {
            assert!(!was_taken);
            return;
        }
    }
    panic!("this computer is too slow for the test");
}

/// It may have closed it for new lists, and calls by itself then.
#[test]
fn a_device_that_closed_its_link_goes_first() {
    let (d, mut peer, ear) = lost_device();
    peer.connect_again(&d);
    thread::sleep(Duration::from_millis(2500));
    let start = Instant::now();
    peer.hang_up();
    ear.recv(&mut [0; 8192]).expect("a call");
    assert!(start.elapsed() > Duration::from_millis(1500));
}

/// Each call to it comes after the usual pause of 2 s.
#[test]
fn a_device_that_drops_each_link_is_not_called_in_a_storm() {
    let (d, mut peer, ear) = lost_device();
    let start = Instant::now();
    let mut calls = 0;
    while start.elapsed() < Duration::from_secs(10) {
        peer.connect_again(&d);
        lose(&peer);
        ear.recv(&mut [0; 8192]).expect("a call");
        calls += 1;
    }
    assert!(calls <= 5, "{calls} calls");
}

/// In another network a stranger can have the last address.
#[test]
fn a_call_to_the_last_address_does_not_say_whom_it_is_for() {
    let (d, mut peer, ear) = lost_device();
    let stream = next_call(&d, &mut peer, &ear);
    stream.set_nonblocking(false).expect("blocking");
    let mut said = String::new();
    std::io::BufReader::new(stream)
        .read_line(&mut said)
        .expect("its identity");
    assert!(said.contains(&d.device_id), "{said}");
    assert!(!said.contains("target") && !said.contains(ID), "{said}");
}

#[test]
fn a_lost_device_that_is_back_is_not_called_again() {
    let (d, mut peer, ear) = lost_device();
    peer.connect_again(&d);
    assert_eq!(calls_within(15, &ear), 0);
}

#[test]
fn a_lost_device_that_is_unpaired_is_not_called_again() {
    let (d, _peer, ear) = lost_device();
    assert!(d.run_cli(&["unpair", ID]).status.success());
    assert_eq!(calls_within(15, &ear), 0);
}

fn calls_within(seconds: u64, ear: &UdpSocket) -> usize {
    let start = Instant::now();
    let mut calls = 0;
    while start.elapsed() < Duration::from_secs(seconds) {
        calls += usize::from(ear.recv(&mut [0; 8192]).is_ok());
    }
    calls
}

/// It has been called once.
fn lost_device() -> (DaemonGuard, RawLinkPeer, UdpSocket) {
    lost(ID)
}

fn lost(id: &str) -> (DaemonGuard, RawLinkPeer, UdpSocket) {
    // `next_call` listens there, too.
    let ear = UdpSocket::bind(("127.0.0.1", common::free_udp_port())).expect("bind");
    ear.set_read_timeout(Some(Duration::from_secs(3)))
        .expect("timeout");
    let d = DaemonGuard::start(DaemonOptions {
        udp_port: common::free_udp_port().to_string(),
        discovery_targets: ear.local_addr().expect("address").to_string(),
        ..DaemonOptions::default()
    });
    let peer = RawLinkPeer::connect_and_pair(&d, id, "One");
    // What it says at its start is over when it is silent for this long.
    while ear.recv(&mut [0; 8192]).is_ok() {}
    lose(&peer);
    assert!((0..3).any(|_| ear.recv(&mut [0; 8192]).is_ok()), "a call");
    (d, peer, ear)
}

fn says_where_it_is(d: &DaemonGuard, id: &str) -> TcpListener {
    let there = TcpListener::bind(("127.0.0.1", 0)).expect("listen");
    there.set_nonblocking(true).expect("nonblocking");
    let port = there.local_addr().expect("address").port();
    let announcement = packet::encode(&Packet::udp_announcement(id, "One", port));
    let udp = UdpSocket::bind(("127.0.0.1", 0)).expect("bind");
    let sent = udp.send_to(&announcement, ("127.0.0.1", d.udp_port));
    sent.expect("send");
    there
}

/// It is lost once more, and this is our connection to it. That waits for as long as the stream is kept, up to 5 s.
fn next_call(d: &DaemonGuard, peer: &mut RawLinkPeer, ear: &UdpSocket) -> std::net::TcpStream {
    peer.connect_again(d);
    lose(peer);
    // Not before: on a slow computer a call after the loss before this one would wait here, and come too early.
    let there = TcpListener::bind(ear.local_addr().expect("address")).expect("listen");
    there.set_nonblocking(true).expect("nonblocking");
    let mut call = None;
    common::wait_for("a call", Duration::from_secs(20), || {
        call = there.accept().ok();
        call.is_some()
    });
    call.expect("a call").0
}

fn lose(peer: &RawLinkPeer) {
    (&peer.below).write_all(&[0; 64]).expect("not TLS");
    wait_until("the end of the link", || peer.is_closed());
}

/// Not the whole network: each phone that hears it would make a new link.
#[test]
fn only_the_changed_device_is_called() {
    if std::env::var("DESKWEAVE_TEST_NETCHANGE").as_deref() != Ok("1") {
        println!("skipped: set DESKWEAVE_TEST_NETCHANGE=1");
        return;
    }
    let d = DaemonGuard::start(DaemonOptions {
        discovery_targets_unset: true,
        log_filter: Some("deskweave=debug".to_owned()),
        ..DaemonOptions::default()
    });
    let mut peer = RawLinkPeer::connect_and_pair(&d, ID, "One");
    let targets = || {
        let log = d.stderr_text();
        let targets = log
            .lines()
            .filter_map(|l| l.split_once("announce targets: "));
        targets.map(|l| l.1.to_owned()).collect::<Vec<_>>()
    };
    let before = targets().len();
    assert!(before > 0, "at the start, everybody");
    choose(&d, "allow", ID, &["files"]);
    wait_until("the announcement", || targets().len() > before);
    assert_eq!(targets()[before..], ["[127.0.0.1:1716]"]);

    // A lost device can be in another network now, and a stranger can have its address here. This
    // address is in none of our networks.
    peer.connect_again(&d);
    let before = targets().len();
    drop(peer);
    thread::sleep(Duration::from_secs(4));
    assert_eq!(targets().len(), before, "nobody is called");
}

/// A firewall can stop all that comes in. Then only that computer can make the link, also after a
/// change on the other one.
#[test]
fn a_computer_that_hears_no_announcement_gets_its_link_back() {
    let nowhere = UdpSocket::bind(("127.0.0.1", 0)).expect("bind");
    let port = common::free_udp_port();
    let open = DaemonGuard::start(DaemonOptions {
        udp_port: port.to_string(),
        discovery_targets: nowhere.local_addr().expect("address").to_string(),
        ..DaemonOptions::default()
    });
    let closed = DaemonGuard::start(DaemonOptions {
        discovery_targets: format!("127.0.0.1:{port}"),
        ..DaemonOptions::default()
    });
    open.wait_for_link(&closed.device_id);
    closed.wait_for_link(&open.device_id);
    common::pair_by_number(&open, &closed);

    let is_linked = || open.find_device(&closed.device_id).expect("it")["connected"] == true;
    choose(&open, "allow", &closed.device_id, &["files"]);
    assert!(!is_linked());
    wait_until("the link is back", is_linked);
    choose(&closed, "allow", &open.device_id, &["files"]);
    wait_until("the lists of both are right", || {
        let link = [
            "send",
            "--no-wait",
            &closed.device_id,
            "https://example.org/",
        ];
        open.run_cli(&link).status.success()
    });
}

fn says(d: &DaemonGuard, args: &[&str]) -> String {
    let out = d.run_cli(args);
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).expect("text")
}

/// Only what fits a device is offered, by what it says of itself. It gets nothing by that.
#[test]
#[cfg(feature = "notifications")]
fn a_phone_and_a_computer_are_offered_what_fits() {
    let tmp = DaemonGuard::new_temp();
    let data = tmp.path().join("data");
    write_trusted(&data, ID, "desktop", Some(json!([])));
    let d = DaemonGuard::start_in(tmp, DaemonOptions::default());
    let list = says(&d, &["allow", ID]);
    assert!(!list.contains("notifications"), "{list}");
    let list = says(&d, &["features"]);
    let last = "\nFits none of your devices: notifications\n";
    assert!(list.ends_with(last), "{list}");
    // The kind is only a proposal.
    choose(&d, "allow", ID, &["notifications"]);
    let list = says(&d, &["features"]);
    assert!(list.contains("\nnotifications Peer\n"), "{list}");
    let list = says(&d, &["allow", ID]);
    let start = "Peer is paired. It may use: notifications. Choose:\n";
    assert!(list.starts_with(start), "{list}");
    assert!(
        list.contains("\n  deskweave allow Peer notifications "),
        "{list}"
    );
    drop(d);

    let tmp = DaemonGuard::new_temp();
    write_trusted(&tmp.path().join("data"), ID, "phone", Some(json!([])));
    let d = DaemonGuard::start_in(tmp, DaemonOptions::default());
    let offers = json!(["clipboard", "files", "notifications"]);
    assert_eq!(d.find_device(ID).expect("it")["offers"], offers);
    let list = says(&d, &["features"]);
    let nobody = match cfg!(all(feature = "drag", feature = "kvm-portal")) {
        true => "\nFits none of your devices: drag, control, be-controlled, swap-control",
        false => "\nFits none of your devices: control, be-controlled, swap-control",
    };
    if cfg!(all(feature = "kvm", target_os = "linux")) {
        assert!(list.contains(nobody), "{list}");
    }
    let list = says(&d, &["allow", ID, "clipboard"]);
    let tap = "tap \"Send clipboard\" in the app";
    assert!(list.contains(tap), "{list}");
    says(&d, &["deny", ID, "clipboard-receive"]);
    let list = says(&d, &["allow", ID, "clipboard-send"]);
    assert!(!list.contains(tap), "nothing comes from it: {list}");
}

/// The other computer has its own choice. We know it from its lists, while it is connected.
#[test]
fn allow_says_if_the_other_side_does_not_allow_it_yet() {
    let d = DaemonGuard::start(DaemonOptions::default());
    let mut lists = capabilities();
    let own = [packet::TYPE_FOLDER, packet::TYPE_SAVED, packet::TYPE_REST];
    lists
        .incoming
        .retain(|t| *t != packet::TYPE_SHARE && !own.contains(t));
    let mut peer = RawLinkPeer::connect_and_pair_as(&d, ID, "One", lists);
    let hint =
        "One does not allow this yet. If it has Weave, allow it there too, with the word files.";
    let list = says(&d, &["allow", ID, "clipboard", "files"]);
    let files = "files         send it files, folders and links, and receive them";
    let expected = format!(
        "One may now:\n  clipboard     share copied text and images, both ways\n  {files}\n    {hint}\n"
    );
    assert_eq!(list, expected);
    peer.connect_again(&d);
    let entry = choose(&d, "allow", ID, &["clipboard"]);
    assert_eq!(entry["notThere"], json!([]));
    peer.connect_again(&d);
    let entry = choose(&d, "allow", ID, &["files-send"]);
    assert_eq!(entry["notThere"], json!(["files"]));
    // That only comes from there, and needs nothing of it.
    peer.connect_again(&d);
    let entry = choose(&d, "allow", ID, &["files-receive"]);
    assert_eq!(entry["notThere"], json!([]));

    drop(peer);
    wait_until("it is away", || {
        d.find_device(ID).expect("it")["connected"] == false
    });
    let list = says(&d, &["allow", ID, "files"]);
    assert!(!list.contains(hint), "unknown while it is away: {list}");
}

/// It brings what it needs of `files`, and never the pointer: without that, nothing is dragged there.
#[test]
#[cfg(all(feature = "drag", any(feature = "kvm-portal", target_os = "macos")))]
fn allow_drag_says_that_control_is_missing() {
    let d = DaemonGuard::start(DaemonOptions::default());
    let mut lists = capabilities();
    lists.incoming.retain(|t| t.starts_with("deskweave.kvm."));
    let _peer = RawLinkPeer::connect_and_pair_as(&d, ID, "One", lists);
    let list = says(&d, &["allow", ID, "drag"]);
    assert!(list.contains("Allow control, too."), "{list}");
    assert!(list.contains("with the word files."), "{list}");
    let features = &d.find_device(ID).expect("it")["features"];
    assert_eq!(features["files-drag"], "on");
    assert_eq!(features["files-send"], "on");
    assert_eq!(features["kvm-send"], "off");
    let list = says(&d, &["allow", ID, "control"]);
    assert!(!list.contains("Allow control, too."), "{list}");
}

/// The word is the other half there.
#[test]
#[cfg(all(feature = "kvm", target_os = "linux"))]
fn the_word_on_the_other_side_is_named() {
    let d = DaemonGuard::start(DaemonOptions::default());
    let mut lists = capabilities();
    lists.incoming.retain(|t| !t.starts_with("deskweave.kvm."));
    let mut peer = RawLinkPeer::connect_and_pair_as(&d, ID, "One", lists);
    for (here, there) in [("control", "be-controlled"), ("be-controlled", "control")] {
        let list = says(&d, &["allow", ID, here]);
        assert!(
            list.contains(&format!("with the word {there}.\n")),
            "{list}"
        );
        peer.connect_again(&d);
    }
}

/// People paste these lines.
#[test]
fn a_harmful_name_is_in_no_command() {
    let d = DaemonGuard::start(DaemonOptions::default());
    let _peer = RawLinkPeer::connect_and_pair(&d, ID, "a|sh");
    let list = says(&d, &["allow", ID]);
    assert!(list.starts_with("a|sh is paired. "), "{list}");
    let start = format!("\n  deskweave allow {} clipboard ", &ID[..8]);
    assert!(
        list.contains(&start) && !list.contains("allow a|sh"),
        "{list}"
    );
    if cfg!(all(feature = "kvm", target_os = "linux")) {
        let list = says(&d, &["allow", ID, "control"]);
        let place = format!("deskweave kvm place {} right\n", &ID[..8]);
        assert!(list.ends_with(&place), "{list}");
    }
}

/// `control` alone does nothing: the computer needs a place.
#[test]
#[cfg(all(feature = "kvm", target_os = "linux"))]
fn allow_control_asks_for_the_place() {
    let tmp = DaemonGuard::new_temp();
    for id in [ID, OTHER] {
        write_trusted(&tmp.path().join("data"), id, "desktop", Some(json!([])));
    }
    let d = DaemonGuard::start_in(tmp, DaemonOptions::default());
    let place = "deskweave kvm place";
    let list = says(&d, &["allow", ID, "control"]);
    assert!(
        list.ends_with(&format!("{place} {} right\n", &ID[..8])),
        "{list}"
    );
    assert!(!says(&d, &["deny", ID, "control"]).contains(place));
    assert!(d.run_cli(&["kvm", "place", ID, "right"]).status.success());
    assert!(!says(&d, &["allow", ID, "control"]).contains(place));
    // Another one needs its own place.
    let list = says(&d, &["allow", OTHER, "control"]);
    assert!(
        list.ends_with(&format!("{place} {} left\n", &OTHER[..8])),
        "{list}"
    );
}

// The switches of older versions. Each device had them all.

/// A folder with the settings of an older version.
struct Old {
    outer: tempfile::TempDir,
}

impl Old {
    fn new(config: Value) -> Self {
        let outer = DaemonGuard::new_temp();
        let old = Self { outer };
        old.switch(config);
        old
    }

    fn path(&self, name: &str) -> std::path::PathBuf {
        self.outer.path().join(name)
    }

    /// Writes `config.json`, as the older version does.
    fn switch(&self, mut config: Value) {
        config["mdns"] = json!(false);
        fs::create_dir_all(self.path("config")).expect("mkdir");
        fs::write(self.path("config/config.json"), config.to_string()).expect("write");
    }

    fn start(&self, policy: Option<&Path>) -> DaemonGuard {
        let options = DaemonOptions {
            mdns: true, // keeps the helper from writing its own config
            policy: policy.map(Path::to_owned),
            ..DaemonOptions::default()
        };
        let [config, data, run] = ["config", "data", "run"].map(|n| self.path(n));
        DaemonGuard::start_with_dirs(DaemonGuard::new_temp(), options, config, data, run)
    }

    fn device(&self, id: &str, kind: &str, allow: Option<Value>) {
        write_trusted(&self.path("data"), id, kind, allow);
    }

    /// Whether `config.json` still has a switch that is on.
    fn has_switches(&self) -> bool {
        let text = fs::read_to_string(self.path("config/config.json")).expect("config");
        let config: Value = serde_json::from_str(&text).expect("json");
        let on = |section: &str, switch: &str| config[section][switch] == true;
        on("clipboard", "sync")
            || on("clipboard", "images")
            || on("files", "receive")
            || on("files", "send")
            || on("kvm", "receive")
            || on("kvm", "send")
            || on("notifications", "receive")
    }
}

fn all_on() -> Value {
    json!({
        "clipboard": { "sync": true, "images": true, "sendConcealed": true },
        "files": { "receive": true, "send": false },
        "kvm": { "receive": true, "send": true, "neighbours": { "right": ID } },
        "notifications": { "receive": true },
        "something": { "new": 1 },
    })
}

#[test]
fn what_worked_before_the_choice_still_works() {
    let old = Old::new(all_on());
    let [phone, empty, damaged, unknown] = ["1", "2", "3", "4"].map(|n| n.repeat(32));
    old.device(ID, "laptop", None);
    old.device(&phone, "phone", None);
    old.device(&empty, "desktop", Some(json!([])));
    old.device(&damaged, "desktop", Some(json!({ "clipboard": true })));
    let odd = json!(["files-receive", "from-the-future", 7, "files-receive"]);
    old.device(&unknown, "desktop", Some(odd));
    let mut d = old.start(None);

    let common = [
        "clipboard-receive",
        "clipboard-send",
        "clipboard-images-receive",
        "clipboard-images-send",
        "files-receive",
    ];
    let computer = [
        &common[..],
        &["kvm-receive", "kvm-send", "notifications-receive"],
    ]
    .concat();
    assert_eq!(
        d.saved_choice(ID),
        json!(computer),
        "a computer keeps notifications"
    );
    // They did nothing for a phone.
    let expected = [&common[..], &["notifications-receive"]].concat();
    assert_eq!(d.saved_choice(&phone), json!(expected));
    for id in [&empty, &damaged] {
        let device = d.find_device(id).expect("still paired");
        assert_eq!(device["paired"], true);
        let features = device["features"].as_object().expect("features");
        assert!(features.values().all(|state| state != "on"), "{features:?}");
    }
    assert!(!old.has_switches());
    let text = fs::read_to_string(old.path("config/config.json")).expect("config");
    let config: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(
        config["clipboard"]["sendConcealed"], true,
        "not a choice for a device"
    );
    assert_eq!(config["kvm"]["neighbours"]["right"], ID);
    assert_eq!(config["something"]["new"], 1);

    // An ID of a later version is kept, and does nothing.
    choose(&d, "allow", &unknown, &["files-receive"]);
    choose(&d, "deny", &unknown, &["files-receive"]);
    assert_eq!(d.saved_choice(&unknown), json!(["from-the-future"]));
    choose(
        &d,
        "deny",
        ID,
        &[
            "clipboard",
            "files",
            "control",
            "be-controlled",
            "notifications",
        ],
    );
    let phone_words = ["clipboard", "files", "notifications"];
    choose(&d, "deny", &phone, &phone_words);
    assert_eq!(d.saved_choice(ID), json!([]));
    for id in [
        "clipboard-send",
        "kvm-receive",
        "kvm-send",
        "notifications-receive",
    ] {
        assert!(state(&d, id) != "on", "{id}");
    }

    // The older program again: it dropped the choice of one device, and turned something on.
    d.stop();
    old.device(ID, "laptop", None);
    old.switch(json!({ "files": { "receive": true } }));
    let mut d = old.start(None);
    assert_eq!(d.saved_choice(ID), json!(["files-receive"]));
    assert_eq!(
        d.saved_choice(&phone),
        json!([]),
        "a choice is never changed by this"
    );
    assert!(!old.has_switches());

    // The switch that swaps Control and Command counted for all until later: each computer gets it, but no phone.
    d.stop();
    old.device(ID, "laptop", Some(json!(["files-receive"])));
    old.switch(json!({ "kvm": { "swapControl": true } }));
    let mut d = old.start(None);
    let now = ["files-receive", "swap-control"];
    assert_eq!(d.saved_choice(ID), json!(now));
    assert_eq!(d.saved_choice(&phone), json!([]));
    assert!(!old.has_switches());
    // Taken away, it stays away.
    choose(&d, "deny", ID, &["swap-control"]);
    d.stop();
    let mut d = old.start(None);
    assert_eq!(d.saved_choice(ID), json!(["files-receive"]));

    // It dropped the choice, and all its switches are off.
    d.stop();
    old.device(ID, "laptop", None);
    let d = old.start(None);
    assert_eq!(d.saved_choice(ID), json!([]));
}

#[test]
fn old_switches_without_a_device_are_turned_off() {
    let old = Old::new(all_on());
    let d = old.start(None);
    assert!(!old.has_switches());
    d.wait_for_log("the switches of 'clipboard' are off now");
    drop(d);
    old.device(ID, "laptop", None);
    let d = old.start(None);
    assert_eq!(d.saved_choice(ID), json!([]));
}

#[test]
fn a_device_file_that_cannot_be_saved_leaves_the_old_switches() {
    let old = Old::new(json!({ "files": { "receive": true } }));
    old.device(ID, "laptop", None);
    old.device(OTHER, "laptop", None);
    // The new file is written here first.
    let in_the_way = old.path(&format!("data/trusted/{ID}.json.tmp"));
    fs::create_dir(&in_the_way).expect("mkdir");
    let config = || fs::read(old.path("config/config.json")).expect("config");
    let before = config();
    let mut d = old.start(None);
    d.wait_for_log("the next start tries again");
    for id in [ID, OTHER] {
        let device = d.find_device(id).expect("it");
        assert_eq!(device["features"]["files-receive"], "on", "{id}");
    }
    assert_eq!(d.saved_choice(ID), Value::Null);
    assert_eq!(d.saved_choice(OTHER), json!(["files-receive"]));
    assert_eq!(config(), before, "it stays as it was");
    choose(&d, "deny", OTHER, &["files"]);
    d.stop();

    fs::remove_dir(&in_the_way).expect("rmdir");
    let mut d = old.start(None);
    assert_eq!(d.saved_choice(ID), json!(["files-receive"]));
    assert_eq!(d.saved_choice(OTHER), json!([]), "a new choice stays");
    assert!(!old.has_switches());
    d.stop();
}

/// Each computer gets the old switch for the keys once, whatever cannot be saved.
/// What the other tests save counts as a device of this version.
#[test]
#[cfg(feature = "kvm")]
fn the_old_switch_for_the_keys_is_not_for_a_device_of_now() {
    let old = Old::new(json!({ "kvm": { "swapControl": true } }));
    let id = common::save_device(&old.outer, "laptop", &["files-send"], [10, 0, 0, 7].into());
    let d = old.start(None);
    assert_eq!(d.saved_choice(&id), json!(["files-send"]));
}

#[test]
#[cfg(feature = "kvm")]
fn the_old_switch_for_the_keys_does_not_come_back() {
    let old = Old::new(json!({ "kvm": { "swapControl": true } }));
    old.device(ID, "laptop", Some(json!([])));
    old.device(OTHER, "desktop", Some(json!([])));
    let blocks = [
        old.path(&format!("data/trusted/{ID}.json.tmp")),
        old.path("config/config.json.tmp"),
    ];
    let swaps = json!(["swap-control"]);
    for (blocked, had) in [(0, json!([])), (1, swaps.clone())] {
        fs::create_dir(&blocks[blocked]).expect("mkdir");
        let mut d = old.start(None);
        assert_eq!(d.saved_choice(ID), had);
        if blocked == 0 {
            assert_eq!(d.saved_choice(OTHER), swaps);
            choose(&d, "deny", OTHER, &["swap-control"]);
        }
        d.stop();
        fs::remove_dir(&blocks[blocked]).expect("rmdir");
    }
    let d = old.start(None);
    assert_eq!(d.saved_choice(ID), swaps);
    assert_eq!(d.saved_choice(OTHER), json!([]), "it was turned off");
    assert!(!old.has_switches());
}

/// Harmless: all devices have their choice by then.
#[test]
fn old_switches_that_cannot_be_turned_off_change_nothing_more() {
    let old = Old::new(json!({ "files": { "receive": true } }));
    old.device(ID, "laptop", None);
    let in_the_way = old.path("config/config.json.tmp");
    fs::create_dir(&in_the_way).expect("mkdir");
    let mut d = old.start(None);
    d.wait_for_log("cannot save that the old switches are off");
    assert_eq!(d.saved_choice(ID), json!(["files-receive"]));
    choose(&d, "deny", ID, &["files"]);
    assert_eq!(state(&d, "files-receive"), "off");
    d.stop();
    let d = old.start(None);
    assert_eq!(state(&d, "files-receive"), "off");
}
