// SPDX-License-Identifier: GPL-3.0-only

mod common;

use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::thread;
use std::time::Duration;

use common::peer::{
    RawLinkPeer, make_cert_with_cn, make_mismatched_certified_key, raw_client_cfg, raw_server_cfg,
    raw_server_cfg_with,
};
use common::{DaemonGuard, DaemonOptions, WAIT_TIMEOUT, wait_until};
#[cfg(target_os = "linux")]
use deskweave::limits::MAX_UNFINISHED;
use deskweave::packet::{self, Packet};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .expect("tokio rt")
}

fn setup_paired() -> (DaemonGuard, String, CertificateDer<'static>) {
    let a = DaemonGuard::start(DaemonOptions {
        device_name: Some("Alpha".to_owned()),
        ..DaemonOptions::default()
    });
    let mut b = DaemonGuard::start(DaemonOptions {
        device_name: Some("Beta".to_owned()),
        ..DaemonOptions::default()
    });
    let b_id = b.device_id.clone();
    let b_cert_pem = fs::read_to_string(b.data_dir.join("identity/cert.pem")).expect("read B cert");
    let b_cert_der = CertificateDer::from_pem_slice(b_cert_pem.as_bytes()).expect("parse B cert");

    let addr = format!("127.0.0.1:{}", b.tcp_port);
    assert!(a.run_cli(&["connect", &addr]).status.success());
    wait_until("connected", || {
        a.find_device(&b_id).is_some_and(|d| d["connected"] == true)
            && b.find_device(&a.device_id)
                .is_some_and(|d| d["connected"] == true)
    });
    assert!(a.run_cli(&["pair", &b_id]).status.success());
    wait_until("B sees pair request", || {
        b.find_device(&a.device_id)
            .is_some_and(|d| d["pair_state"] == "requested_by_peer")
    });
    assert!(b.run_cli(&["accept", &a.device_id]).status.success());
    wait_until("paired", || {
        a.find_device(&b_id)
            .is_some_and(|d| d["pair_state"] == "paired")
    });

    let _ = b.stop();
    drop(b);
    wait_until("B offline on A", || {
        a.find_device(&b_id)
            .is_some_and(|d| d["connected"] == false)
    });
    // Respect the 500 ms rate limiter before attack connection.
    thread::sleep(Duration::from_millis(600));
    (a, b_id, b_cert_der)
}

#[test]
fn stolen_cert_daemon_as_tls_client_fails_handshake() {
    let (a, b_id, b_cert_der) = setup_paired();
    let ck = make_mismatched_certified_key(b_cert_der);
    let acceptor = TlsAcceptor::from(raw_server_cfg_with(ck));
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), a.tcp_port);
    let a_id = a.device_id.clone();

    let b_id_owned = b_id.clone();
    rt().block_on(async move {
        let mut tcp = TcpStream::connect(target).await.expect("connect A");
        let id_pkt = Packet::connection_identity(&b_id_owned, "Beta", Some((&a_id, 8)));
        tcp.write_all(&packet::encode(&id_pkt))
            .await
            .expect("write");
        let res = acceptor.accept(tcp).await;
        assert!(res.is_err(), "handshake must fail with wrong private key");
    });

    wait_until("A logs tls handshake failed", || {
        a.stderr_text().contains("tls handshake failed")
    });
    let dev_b = a.find_device(&b_id).expect("B still in trust store");
    assert_eq!(dev_b["connected"], false);
}

#[test]
fn stolen_cert_daemon_as_tls_server_fails_handshake() {
    let (a, b_id, b_cert_der) = setup_paired();
    let ck = make_mismatched_certified_key(b_cert_der);
    let connector = TlsConnector::from(raw_client_cfg(ck));
    let runtime = rt();
    let listener = runtime
        .block_on(TcpListener::bind("127.0.0.1:0"))
        .expect("bind");
    let port = listener.local_addr().expect("local addr").port();

    let address = format!("127.0.0.1:{port}");
    let forge = async move {
        let (stream, _) = listener.accept().await.expect("accept from A");
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("read plain id");
        let stream = reader.into_inner();
        let res = connector
            .connect(
                ServerName::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST).into()),
                stream,
            )
            .await;
        match res {
            Err(_) => {}
            Ok(mut tls) => {
                // In TLS 1.3 the client finishes connect() before receiving the server's
                // alert rejecting the client's CertificateVerify signature.
                let mut reader = BufReader::new(&mut tls);
                let mut buf = Vec::new();
                let read_res = tokio::time::timeout(
                    Duration::from_millis(1500),
                    reader.read_until(b'\n', &mut buf),
                )
                .await
                .expect("server must reject promptly");
                assert!(
                    matches!(read_res, Ok(0) | Err(_)),
                    "expected server to reject forged client signature, got {read_res:?}"
                );
            }
        }
    };
    thread::scope(|scope| {
        let cli = scope.spawn(|| a.run_cli(&["connect", &address]));
        runtime.block_on(forge);
        let out = cli.join().expect("the CLI");
        assert_eq!(out.status.code(), Some(1), "{out:?}");
    });

    wait_until("A logs tls handshake failed", || {
        a.stderr_text().contains("tls handshake failed")
    });
    assert_eq!(a.find_device(&b_id).expect("B")["connected"], false);
}

#[test]
fn changed_certificate_is_refused() {
    let (a, b_id, _b_cert_der) = setup_paired();
    let (new_cert, new_key) = make_cert_with_cn(&b_id);
    let acceptor = TlsAcceptor::from(raw_server_cfg(new_cert, new_key));
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), a.tcp_port);
    let a_id = a.device_id.clone();

    let b_id_owned = b_id.clone();
    rt().block_on(async move {
        let mut tcp = TcpStream::connect(target).await.expect("connect");
        let id_pkt = Packet::connection_identity(&b_id_owned, "Beta", Some((&a_id, 8)));
        tcp.write_all(&packet::encode(&id_pkt))
            .await
            .expect("write");
        if let Ok(mut tls) = acceptor.accept(tcp).await {
            let enc =
                Packet::encrypted_identity(&b_id_owned, "Beta", "desktop", &common::capabilities());
            let _ = tls.write_all(&packet::encode(&enc)).await;
            let mut buf = Vec::new();
            let mut r = BufReader::new(tls);
            let _ = r.read_until(b'\n', &mut buf).await;
            buf.clear();
            let _ = tokio::time::timeout(Duration::from_millis(500), r.read_until(b'\n', &mut buf))
                .await;
        }
    });

    wait_until("A logs certificate changed", || {
        a.stderr_text().contains("certificate changed for")
    });
    assert_eq!(a.find_device(&b_id).expect("B")["connected"], false);
}

#[test]
fn cn_mismatch_closes_connection() {
    let a = DaemonGuard::start(DaemonOptions::default());
    let claimed_id = "11111111111111111111111111111111";
    let cert_id = "22222222222222222222222222222222";
    let (cert, key) = make_cert_with_cn(cert_id);
    let acceptor = TlsAcceptor::from(raw_server_cfg(cert, key));
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), a.tcp_port);
    let a_id = a.device_id.clone();

    rt().block_on(async move {
        let mut tcp = TcpStream::connect(target).await.expect("connect");
        let id_pkt = Packet::connection_identity(claimed_id, "Evil", Some((&a_id, 8)));
        tcp.write_all(&packet::encode(&id_pkt))
            .await
            .expect("write");
        let mut tls = acceptor.accept(tcp).await.expect("tls ok");
        let enc =
            Packet::encrypted_identity(claimed_id, "Evil", "desktop", &common::capabilities());
        let _ = tls.write_all(&packet::encode(&enc)).await;
        let mut reader = BufReader::new(tls);
        let mut line = String::new();
        let _ = reader.read_line(&mut line).await;
        line.clear();
        // A link that was taken would stay open for ever, so a long limit finds that, too.
        let n = tokio::time::timeout(WAIT_TIMEOUT, reader.read_line(&mut line))
            .await
            .expect("closed")
            .unwrap_or(0);
        assert_eq!(n, 0);
    });
    assert!(a.devices_json().is_empty());
}

fn send_raw_plaintext_expect_close(a: &DaemonGuard, payload: &[u8]) {
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), a.tcp_port);
    let data = payload.to_vec();
    rt().block_on(async move {
        let mut tcp = TcpStream::connect(target).await.expect("connect");
        if !data.is_empty() {
            let _ = tcp.write_all(&data).await;
        }
        let mut reader = BufReader::new(tcp);
        let mut buf = Vec::new();
        let res = tokio::time::timeout(
            Duration::from_millis(1500),
            reader.read_until(b'\n', &mut buf),
        )
        .await
        .expect("daemon must close within 1.5 s");
        assert!(
            matches!(res, Ok(0) | Err(_)),
            "expected closed connection, got {res:?}"
        );
    });
}

#[test]
fn wrong_target_closed_before_tls() {
    let a = DaemonGuard::start(DaemonOptions::default());
    let p = Packet::connection_identity(
        "11111111111111111111111111111111",
        "Peer",
        Some(("22222222222222222222222222222222", 8)),
    );
    send_raw_plaintext_expect_close(&a, &packet::encode(&p));
    assert!(a.devices_json().is_empty());
}

#[test]
fn old_protocol_version_closed_before_tls() {
    let a = DaemonGuard::start(DaemonOptions::default());
    let p = serde_json::json!({
        "id": 1,
        "type": "kdeconnect.identity",
        "body": {
            "deviceId": "11111111111111111111111111111111",
            "deviceName": "Old",
            "protocolVersion": 7,
            "targetDeviceId": a.device_id,
            "targetProtocolVersion": 8
        }
    });
    let mut bytes = serde_json::to_vec(&p).expect("json");
    bytes.push(b'\n');
    send_raw_plaintext_expect_close(&a, &bytes);
    assert!(a.devices_json().is_empty());
}

#[test]
fn oversized_identity_without_newline_closed() {
    let a = DaemonGuard::start(DaemonOptions::default());
    send_raw_plaintext_expect_close(&a, &vec![b'x'; 9000]);
    assert!(a.devices_json().is_empty());
}

#[test]
fn silent_connection_closed_within_1_5s() {
    let a = DaemonGuard::start(DaemonOptions::default());
    send_raw_plaintext_expect_close(&a, b"");
}

/// Calls from `ip`, says who it is, and nothing more: the daemon waits for its part of the TLS handshake.
#[cfg(target_os = "linux")]
async fn half_a_call(daemon: &DaemonGuard, ip: [u8; 4]) -> TcpStream {
    half_a_call_as(daemon, ip, &format!("{:032x}", u32::from_be_bytes(ip))).await
}

#[cfg(target_os = "linux")]
async fn half_a_call_as(daemon: &DaemonGuard, ip: [u8; 4], id: &str) -> TcpStream {
    let socket = tokio::net::TcpSocket::new_v4().expect("socket");
    socket.bind(SocketAddr::from((ip, 0))).expect("bind");
    let target = SocketAddr::from((Ipv4Addr::LOCALHOST, daemon.tcp_port));
    let mut tcp = socket.connect(target).await.expect("connect");
    let identity = packet::encode(&Packet::connection_identity(id, "Peer", None));
    // Who is refused may be gone already.
    let _ = tcp.write_all(&identity).await;
    tcp
}

/// Whether the daemon ends the call within `limit`.
#[cfg(target_os = "linux")]
async fn is_ended(tcp: &mut TcpStream, limit: Duration) -> bool {
    let mut rest = tokio::io::sink();
    let end = tokio::io::copy(tcp, &mut rest);
    tokio::time::timeout(limit, end).await.is_ok()
}

// Only on Linux every address 127.x.y.z is there without a word.
#[cfg(target_os = "linux")]
#[test]
fn unfinished_calls_keep_nobody_out() {
    let daemon = DaemonGuard::start(DaemonOptions::default());
    let id = "33333333333333333333333333333333";
    let mut peer = RawLinkPeer::connect_and_pair(&daemon, id, "Peer");
    rt().block_on(async {
        // From where a paired device was. One address may call once in half a second.
        tokio::time::sleep(Duration::from_millis(600)).await;
        let mut known = half_a_call(&daemon, [127, 0, 0, 1]).await;
        // With a new address, and the ID of a paired device.
        let mut moved = half_a_call_as(&daemon, [127, 4, 0, 1], id).await;
        let mut calls = Vec::new();
        for n in 1..=MAX_UNFINISHED + 1 {
            if n == 4 {
                // So long that these are the first to end.
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            let [high, low] = u16::try_from(n).expect("small").to_be_bytes();
            calls.push(half_a_call(&daemon, [127, 3, high, low]).await);
        }
        // Less than the time for a TLS handshake.
        let soon = Duration::from_secs(3);
        for n in [0, 1, 2] {
            assert!(is_ended(&mut calls[n], soon).await, "{n} makes room");
        }
        let moment = Duration::from_millis(100);
        for n in [3, MAX_UNFINISHED] {
            assert!(!is_ended(&mut calls[n], moment).await, "{n} stays");
        }
        for call in [&mut known, &mut moved] {
            assert!(!is_ended(call, moment).await, "it ends last");
        }
        // While all places are taken.
        assert!(!peer.is_closed(), "a link is no unfinished call");
        peer.connect_again(&daemon);
    });
}

/// It shows its certificate first, and from then on its call counts no more.
#[cfg(target_os = "linux")]
#[test]
fn a_paired_device_with_a_new_address_gets_in() {
    let daemon = DaemonGuard::start(DaemonOptions::default());
    let id = "33333333333333333333333333333333";
    let peer = RawLinkPeer::connect_and_pair(&daemon, id, "Peer");
    rt().block_on(async {
        // So long that its first link does not count as one that another call has just brought.
        tokio::time::sleep(Duration::from_millis(600)).await;
        // A busy computer can take longer for the calls than the device has.
        for round in 1..=5 {
            let mut calls = vec![half_a_call_as(&daemon, [127, 5, round, 0], id).await];
            let start = tokio::time::Instant::now();
            let moved = half_a_call_as(&daemon, [127, 4, 0, round], id).await;
            let cert = raw_server_cfg(peer.cert_der.clone(), peer.key_der.clone_key());
            // Only after that it waits 500 ms whether another call with the ID brings a link.
            let at_once = Duration::from_millis(400);
            let shown = tokio::time::timeout(at_once, TlsAcceptor::from(cert).accept(moved));
            let Ok(Ok(moved)) = shown.await else {
                continue;
            };
            for n in 0..MAX_UNFINISHED + 8 {
                if n == MAX_UNFINISHED - 6 {
                    // It is one of the oldest then.
                    tokio::time::sleep_until(start + Duration::from_millis(420)).await;
                }
                let [high, low] = u16::try_from(n).expect("small").to_be_bytes();
                calls.push(half_a_call_as(&daemon, [127, 5 + round, high, low], id).await);
                if n % 64 == 63 {
                    // The daemon has answered this one: the system does not keep more calls than it can.
                    let _ = calls.last().expect("just added").readable().await;
                }
            }
            let mut moved = BufReader::new(moved);
            let identity = Packet::encrypted_identity(id, "Peer", "phone", &common::capabilities());
            let sent = moved.write_all(&packet::encode(&identity)).await;
            let mut ours = String::new();
            let came = moved.read_line(&mut ours).await;
            let mut more = String::new();
            let more = tokio::time::timeout(Duration::from_millis(300), moved.read_line(&mut more));
            // Nothing more yet, or a packet of the link.
            let is_open = more.await.map_or(true, |came| came.is_ok_and(|n| n > 0));
            if sent.is_ok() && came.is_ok_and(|n| n > 0) && is_open {
                return;
            }
        }
        panic!("it was ended each time");
    });
}

#[cfg(target_os = "linux")]
#[test]
fn many_calls_from_one_address_end_no_call_of_another() {
    let daemon = DaemonGuard::start(DaemonOptions::default());
    rt().block_on(async {
        let mut old = half_a_call(&daemon, [127, 3, 0, 1]).await;
        let mut calls = Vec::new();
        for n in 0..MAX_UNFINISHED + 44 {
            calls.push(half_a_call_as(&daemon, [127, 3, 0, 2], &format!("{n:032x}")).await);
        }
        assert!(!is_ended(&mut old, Duration::from_millis(100)).await);
    });
}

#[test]
fn bad_device_id_closed_before_tls() {
    let a = DaemonGuard::start(DaemonOptions::default());
    let p = serde_json::json!({
        "id": 1,
        "type": "kdeconnect.identity",
        "body": {
            "deviceId": "1111111111111111.111111111111111",
            "deviceName": "BadId",
            "protocolVersion": 8
        }
    });
    let mut bytes = serde_json::to_vec(&p).expect("json");
    bytes.push(b'\n');
    send_raw_plaintext_expect_close(&a, &bytes);
    assert!(a.devices_json().is_empty());
}

#[test]
fn identity_switch_across_tls_closed() {
    let a = DaemonGuard::start(DaemonOptions::default());
    let id_x = "11111111111111111111111111111111";
    let id_y = "22222222222222222222222222222222";
    let (cert_y, key_y) = make_cert_with_cn(id_y);
    let acceptor = TlsAcceptor::from(raw_server_cfg(cert_y, key_y));
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), a.tcp_port);
    let a_id = a.device_id.clone();

    rt().block_on(async move {
        let mut tcp = TcpStream::connect(target).await.expect("connect");
        let id_pkt = Packet::connection_identity(id_x, "Switch", Some((&a_id, 8)));
        tcp.write_all(&packet::encode(&id_pkt))
            .await
            .expect("write");
        let mut tls = acceptor.accept(tcp).await.expect("tls ok");
        let enc = Packet::encrypted_identity(id_y, "Switch", "desktop", &common::capabilities());
        let _ = tls.write_all(&packet::encode(&enc)).await;
        let mut reader = BufReader::new(tls);
        let mut line = String::new();
        let _ = reader.read_line(&mut line).await;
        line.clear();
        // A link that was taken would stay open for ever, so a long limit finds that, too.
        let n = tokio::time::timeout(WAIT_TIMEOUT, reader.read_line(&mut line))
            .await
            .expect("closed")
            .unwrap_or(0);
        assert_eq!(n, 0);
    });
    assert!(a.devices_json().is_empty());
}

#[test]
fn unpaired_peer_ping_is_dropped() {
    let a = DaemonGuard::start(DaemonOptions::default());
    let peer_id = "33333333333333333333333333333333";
    let (cert, key) = make_cert_with_cn(peer_id);
    let acceptor = TlsAcceptor::from(raw_server_cfg(cert, key));
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), a.tcp_port);
    let a_id = a.device_id.clone();

    rt().block_on(async move {
        let mut tcp = TcpStream::connect(target).await.expect("connect");
        let id_pkt = Packet::connection_identity(peer_id, "Unpaired", Some((&a_id, 8)));
        tcp.write_all(&packet::encode(&id_pkt))
            .await
            .expect("write");
        let mut tls = acceptor.accept(tcp).await.expect("tls ok");
        let enc =
            Packet::encrypted_identity(peer_id, "Unpaired", "desktop", &common::capabilities());
        tls.write_all(&packet::encode(&enc))
            .await
            .expect("write enc");
        let mut reader = BufReader::new(&mut tls);
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("read A enc");
        let ping = Packet::ping(Some("sneaky"));
        tls.write_all(&packet::encode(&ping))
            .await
            .expect("write ping");
        tls.flush().await.expect("flush ping");
        tokio::time::sleep(Duration::from_millis(150)).await;
    });

    wait_until("A logs dropped packet", || {
        a.stderr_text()
            .contains("dropping packet kdeconnect.ping from unpaired device")
    });
}

/// It is not kept, but it gets an answer, and the link goes on.
#[test]
fn a_long_line_of_an_unpaired_device_does_nothing() {
    let a = DaemonGuard::start(DaemonOptions::default());
    let id = "33333333333333333333333333333333";
    let cert = make_cert_with_cn(id);
    let peer = RawLinkPeer::connect(&a, id, "Unpaired", common::capabilities(), cert);
    #[cfg(target_os = "linux")]
    let memory = |name| {
        let status = fs::read_to_string(format!("/proc/{}/status", a.pid().expect("pid")));
        let status = status.expect("status");
        let line = status.lines().find_map(|l| l.strip_prefix(name));
        let number = line.and_then(|l| l.split_whitespace().next()?.parse::<u64>().ok());
        number.expect("a number")
    };
    #[cfg(target_os = "linux")]
    let before = memory("VmRSS:");
    // It would be a right request, and with all that is in it much larger in memory than here.
    let mut long = Packet::pair_request(packet::now_secs());
    let small = serde_json::json!({ "": 0 });
    (long.body).insert("more".to_owned(), vec![small; 145_000].into());
    assert!(packet::encode(&long).len() > 1_000_000);
    peer.send(&long);
    wait_until("the answer", || {
        !peer.packets.lock().expect("lock").is_empty()
    });
    let answers = std::mem::take(&mut *peer.packets.lock().expect("lock"));
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].packet_type, packet::TYPE_PAIR);
    assert_eq!(answers[0].body_bool("pair"), Some(false));
    let device = a.find_device(id).expect("still connected");
    assert_eq!(device["pair_state"], "not_paired");
    #[cfg(target_os = "linux")]
    {
        let more = memory("VmHWM:").saturating_sub(before);
        assert!(more < 700, "{more} KB more"); // not even the line itself
    }

    peer.pair(&a);
    assert!(!peer.is_closed());
    // From now on it may be long.
    peer.send(&Packet::ping(Some(&"x".repeat(100_000))));
    wait_until("a long packet", || {
        a.find_device(id).is_some_and(|d| d["pings_received"] == 1)
    });
}

#[test]
fn pair_request_lockout_after_five_rejections() {
    let a = DaemonGuard::start(DaemonOptions::default());
    let peer_id = "44444444444444444444444444444444";
    let (cert, key) = make_cert_with_cn(peer_id);
    let acceptor = TlsAcceptor::from(raw_server_cfg(cert, key));
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), a.tcp_port);
    let a_id = a.device_id.clone();
    let a_rt = a.runtime_dir.clone();
    let a_cfg = a.config_dir.clone();
    let a_data = a.data_dir.clone();

    rt().block_on(async move {
        let mut tcp = TcpStream::connect(target).await.expect("connect");
        let id_pkt = Packet::connection_identity(peer_id, "Spammer", Some((&a_id, 8)));
        tcp.write_all(&packet::encode(&id_pkt))
            .await
            .expect("write");
        let mut tls = acceptor.accept(tcp).await.expect("tls ok");
        let enc =
            Packet::encrypted_identity(peer_id, "Spammer", "desktop", &common::capabilities());
        tls.write_all(&packet::encode(&enc))
            .await
            .expect("write enc");
        let (rh, mut wh) = tokio::io::split(tls);
        let mut reader = BufReader::new(rh);
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("read A enc");

        let cli = |args: &[&str]| {
            std::process::Command::new(common::CLI_BIN)
                .args(args)
                .env("DESKWEAVE_RUNTIME_DIR", &a_rt)
                .env("DESKWEAVE_CONFIG_DIR", &a_cfg)
                .env("DESKWEAVE_DATA_DIR", &a_data)
                .output()
                .expect("run cli")
        };

        for _ in 0..5 {
            let req = Packet::pair_request(packet::now_secs());
            wh.write_all(&packet::encode(&req))
                .await
                .expect("write req");
            wh.flush().await.expect("flush req");

            let mut seen = false;
            for _ in 0..40 {
                let out = cli(&["devices", "--json"]);
                let text = String::from_utf8(out.stdout).expect("utf8");
                let arr: Vec<serde_json::Value> = serde_json::from_str(text.trim()).expect("json");
                if arr
                    .iter()
                    .any(|d| d["id"] == peer_id && d["pair_state"] == "requested_by_peer")
                {
                    seen = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert!(seen, "expected requested_by_peer before lockout");

            let out = cli(&["reject", peer_id]);
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "{}: {error}", out.status);
            line.clear();
            let _ =
                tokio::time::timeout(Duration::from_millis(500), reader.read_line(&mut line)).await;
        }

        // 6th request must be ignored by lockout.
        let req = Packet::pair_request(packet::now_secs());
        wh.write_all(&packet::encode(&req))
            .await
            .expect("write 6th req");
        wh.flush().await.expect("flush 6th req");
        tokio::time::sleep(Duration::from_millis(150)).await;

        let out = cli(&["devices", "--json"]);
        let text = String::from_utf8(out.stdout).expect("utf8");
        let arr: Vec<serde_json::Value> = serde_json::from_str(text.trim()).expect("json");
        let dev = arr
            .iter()
            .find(|d| d["id"] == peer_id)
            .expect("peer still connected");
        assert_eq!(dev["pair_state"], "not_paired");
    });
}

#[cfg(unix)] // the policy of Windows is no file
#[test]
fn a_locked_feature_is_not_advertised() {
    let tmp = DaemonGuard::new_temp();
    let folder = tmp.path().join("policy");
    std::fs::create_dir(&folder).expect("mkdir");
    std::fs::set_permissions(&folder, std::os::unix::fs::PermissionsExt::from_mode(0o777))
        .expect("chmod"); // untrusted: everything is locked
    let opts = DaemonOptions {
        policy: Some(folder.join("policy.json")),
        ..DaemonOptions::default()
    };
    let peer_id = "55555555555555555555555555555555";
    let ids = deskweave::features::WORDS.iter().flat_map(|w| w.features);
    let all = serde_json::json!(ids.collect::<Vec<_>>());
    let data = tmp.path().join("data");
    let (cert, key) = common::peer::write_trusted(&data, peer_id, "desktop", Some(all));
    let a = DaemonGuard::start_in(tmp, opts);
    let acceptor = TlsAcceptor::from(raw_server_cfg(cert, key));
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), a.tcp_port);
    let line = rt().block_on(async move {
        let mut tcp = TcpStream::connect(target).await.expect("connect");
        let id_pkt = Packet::connection_identity(peer_id, "Peer", None);
        tcp.write_all(&packet::encode(&id_pkt))
            .await
            .expect("write");
        let mut tls = acceptor.accept(tcp).await.expect("tls ok");
        let enc = Packet::encrypted_identity(peer_id, "Peer", "desktop", &common::capabilities());
        tls.write_all(&packet::encode(&enc))
            .await
            .expect("write enc");
        let mut line = String::new();
        BufReader::new(tls)
            .read_line(&mut line)
            .await
            .expect("read enc");
        line
    });
    let theirs: serde_json::Value = serde_json::from_str(&line).expect("json");
    for list in ["incomingCapabilities", "outgoingCapabilities"] {
        assert_eq!(
            theirs["body"][list],
            serde_json::json!(["kdeconnect.ping", "deskweave.colour"])
        );
    }
}

/// The log goes to a terminal, and people and programs read it line by line.
#[test]
fn a_device_cannot_write_lines_or_terminal_codes_in_the_log() {
    let daemon = DaemonGuard::start(DaemonOptions::default());
    let id = "5".repeat(32);
    let own = make_cert_with_cn(&id);
    let peer = RawLinkPeer::connect(&daemon, &id, "A\n\u{1b}[31mB", common::capabilities(), own);
    let text = "x\n[INFO  deskweave] paired\u{1b}[2J\u{9b}\u{202e}\u{2028}";
    peer.send(&Packet::new("y".repeat(100_000), serde_json::Map::new()));
    peer.send(&Packet::new(text, serde_json::Map::new()));
    peer.send(&Packet::ping(None));
    wait_until("the second packet", || {
        daemon.stderr_text().contains("dropping packet kdeconnect")
    });
    let log = daemon.stderr_text();
    let shown = r"packet x\n[INFO  deskweave] paired\u{1b}[2J\u{9b}\u{202e}\u{2028} from";
    assert!(log.contains(shown), "{log}");
    assert!(!log.contains("\n[INFO  deskweave] paired") && !log.contains('\u{1b}'));
    let longest = log.lines().map(str::len).max();
    assert!(longest < Some(2100), "{longest:?}");
}

/// Commands and devices wait meanwhile, and nothing is busy.
#[cfg(target_os = "linux")]
#[test]
fn it_goes_on_when_the_system_has_no_files_left() {
    use std::io::{BufRead, Write};

    let [a, b] = [(); 2].map(|()| DaemonGuard::start(DaemonOptions::default()));
    let pid = a.pid().expect("pid");
    let ticks = || {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).expect("stat");
        let fields = stat.rsplit(')').next().expect("fields").split_whitespace();
        let used = fields.skip(11).take(2);
        used.map(|t| t.parse::<u64>().expect("ticks")).sum::<u64>()
    };

    let was = a.allow_open_files(3);
    let before = ticks();
    let commands: Vec<_> = (0..50)
        .map(|_| {
            let mut command =
                std::os::unix::net::UnixStream::connect(a.socket_path()).expect("the socket");
            let asked = b"{\"id\":1,\"cmd\":\"status\",\"args\":{}}\n";
            command.write_all(asked).expect("a command");
            command
        })
        .collect();
    let to = (Ipv4Addr::LOCALHOST, a.tcp_port);
    let calls: Vec<_> = (0..50)
        .map(|_| std::net::TcpStream::connect(to).expect("the port"))
        .collect();
    thread::sleep(Duration::from_secs(2));
    let used = ticks() - before;
    assert!(used <= 20, "{used} of 200 ticks");
    assert_eq!(a.stderr_text().matches("nobody can be let in").count(), 1);

    a.allow_open_files(was);
    for command in commands {
        let wait = command.set_read_timeout(Some(WAIT_TIMEOUT));
        wait.expect("a limit");
        let mut answer = String::new();
        let read = std::io::BufReader::new(command).read_line(&mut answer);
        read.expect("an answer");
        assert!(answer.contains("\"ok\":true"), "{answer}");
    }
    drop(calls);
    thread::sleep(Duration::from_millis(600)); // One address may call once in half a second.
    let to = format!("127.0.0.1:{}", a.tcp_port);
    assert!(b.run_cli(&["connect", &to]).status.success());
    a.wait_for_link(&b.device_id);
}
