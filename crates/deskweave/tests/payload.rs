// SPDX-License-Identifier: GPL-3.0-only

#![cfg(feature = "clipboard")]
#![expect(
    clippy::disallowed_methods,
    reason = "only the program has to be small"
)]

mod common;

use std::future::pending;
use std::io::ErrorKind::{TimedOut, WouldBlock};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use common::peer::*;
use common::{DaemonGuard, DaemonOptions, WAIT_TIMEOUT, wait_until};
use deskweave::clipboard::{PNG_SIGNATURE, sha256};
use deskweave::devices::LinkMsg;
use deskweave::packet::Packet;
use deskweave::payload::{self, OfferTarget, PayloadError, PayloadLimits, PayloadState};
use deskweave::tls;
use rustls::ServerConfig;
use rustls::pki_types::CertificateDer;
use serde_json::Map;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, LocalSet};
use tokio_rustls::{TlsAcceptor, TlsConnector};

const TINY_PNG: &[u8] = include_bytes!("fixtures/tiny.png");
const TINY_PNG_SHA256: &str = "aef2b5ffc5462d700e5e2bd2cbc47c8ee88bd632eb0915864f06e541368db54b";

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn deterministic_png_payload(len: usize) -> Vec<u8> {
    assert!(len >= PNG_SIGNATURE.len());
    let mut out = vec![0u8; len];
    out[..PNG_SIGNATURE.len()].copy_from_slice(PNG_SIGNATURE);
    let mut state: u64 = 0x51a7_c0de_1234_5678;
    for b in &mut out[PNG_SIGNATURE.len()..] {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        *b = (state >> 33) as u8;
    }
    out
}

fn runtime() -> tokio::runtime::Runtime {
    let mut runtime = tokio::runtime::Builder::new_current_thread();
    runtime.enable_all().build().expect("a runtime")
}

fn limits((port_min, port_max): (u16, u16), timeout: Duration) -> PayloadLimits {
    PayloadLimits {
        port_min,
        port_max,
        timeout,
    }
}

/// Offers it in the background to the one with this certificate, who is told of it.
async fn offered(
    state: &Rc<PayloadState>,
    cfg: &Arc<ServerConfig>,
    to: &CertificateDer<'_>,
    data: &[u8],
) -> (JoinHandle<Result<(), PayloadError>>, Packet) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let to = OfferTarget {
        peer_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        cert_der: to.to_vec(),
        tx,
    };
    let (cfg, state, data) = (Arc::clone(cfg), Rc::clone(state), Rc::from(data));
    let offer = tokio::task::spawn_local(async move {
        let packet = Packet::clipboard_file("1.png");
        payload::offer(cfg, &state, to, packet, data, pending()).await
    });
    let LinkMsg::Send(packet) = rx.recv().await.expect("a packet") else {
        panic!("expected Send");
    };
    (offer, packet)
}

#[cfg(target_os = "linux")]
fn read_vm_hwm(pid: u32) -> Option<String> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    text.lines()
        .find(|l| l.starts_with("VmHWM:"))
        .map(|l| l.trim().to_owned())
}

#[test]
fn tiny_png_fixture_matches_plan_hash() {
    assert_eq!(TINY_PNG.len(), 98);
    assert_eq!(hex_lower(&sha256(TINY_PNG)), TINY_PNG_SHA256);
    assert!(TINY_PNG.starts_with(PNG_SIGNATURE));
}

#[test]
fn daemon_fetches_1mib_clipboard_payload_and_checks_sha256() {
    let (pmin, pmax) = pick_free_port_range(2);
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        allow: &["clipboard"],
        ..Default::default()
    });

    let peer = RawLinkPeer::connect_and_pair(&d, "aaaa1111111111111111111111111111", "PayloadPeer");
    let data = deterministic_png_payload(1_048_576);
    let expected_hash = sha256(&data);

    let listener = std::net::TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, pmin))
        .expect("bind payload server");
    let server_cfg = raw_server_cfg(peer.cert_der.clone(), peer.key_der.clone_key());
    let data_for_srv = data.clone();
    let srv_thread = thread::spawn(move || {
        let rt = runtime();
        rt.block_on(async move {
            listener.set_nonblocking(true).expect("nonblocking");
            let listener = TcpListener::from_std(listener).expect("tokio listener");
            let (stream, _) = listener.accept().await.expect("accept daemon fetch");
            let mut tls = TlsAcceptor::from(server_cfg)
                .accept(stream)
                .await
                .expect("tls accept");
            tls.write_all(&data_for_srv).await.expect("write 1 MiB");
            tls.flush().await.expect("flush");
            tls.shutdown().await.expect("shutdown");
        });
    });

    let mut pkt = Packet::clipboard_file("1700000000001.png");
    pkt.with_payload_info(data.len() as u64, pmin);
    peer.send(&pkt);

    wait_until("daemon received 1 MiB image payload", || {
        d.stderr_text()
            .contains(&format!("clipboard: received image {} bytes", data.len()))
    });
    srv_thread.join().expect("server thread joined");

    #[cfg(target_os = "linux")]
    if let Some(pid) = d.pid() {
        let hwm = read_vm_hwm(pid).unwrap_or_else(|| "unavailable".to_owned());
        println!("payload test 1 peak RSS (1 MiB): {hwm}");
    }

    d.stop();
    assert!(!d.stderr_text().contains("1700000000001.png"));

    // Also verify exact byte-for-byte SHA-256 through payload::fetch directly.
    let rt = runtime();
    let local = LocalSet::new();
    let limits = limits((pmin, pmax), Duration::from_secs(5));
    let fetched = rt.block_on(local.run_until(async move {
        let (recv_cert, recv_key) = make_cert_with_cn("dddd1111111111111111111111111111");
        let (send_cert, send_key) = make_cert_with_cn("eeee1111111111111111111111111111");
        let send_srv =
            tls::build_server_config(send_cert.clone(), send_key).expect("sender srv cfg");
        let recv_cli = tls::build_client_config(recv_cert.clone(), recv_key).expect("recv cli cfg");
        let state = Rc::new(PayloadState::new(limits));
        let (offer, pkt) = offered(&state, &send_srv, &recv_cert, &data).await;
        let got = payload::fetch(
            recv_cli,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            send_cert.as_ref(),
            &pkt,
            10 * 1024 * 1024,
            &limits,
        )
        .await
        .expect("fetch 1 MiB");
        offer.await.expect("join").expect("offer ok");
        got
    }));
    assert_eq!(fetched.len(), 1_048_576);
    assert_eq!(sha256(&fetched), expected_hash);
}

#[test]
fn offer_delivers_tiny_png_and_rejects_wrong_and_stolen_certs() {
    let (pmin, pmax) = pick_free_port_range(4);
    let limits = limits((pmin, pmax), Duration::from_secs(5));
    let rt = runtime();
    let local = LocalSet::new();

    rt.block_on(local.run_until(async move {
        let (srv_cert, srv_key) = make_cert_with_cn("11110000111100001111000011110000");
        let (good_cert, good_key) = make_cert_with_cn("22220000222200002222000022220000");
        let (wrong_cert, wrong_key) = make_cert_with_cn("33330000333300003333000033330000");
        let srv_cfg = tls::build_server_config(srv_cert.clone(), srv_key).expect("srv cfg");
        let state = Rc::new(PayloadState::new(limits));

        // Happy path: matching cert gets exact tiny.png bytes.
        {
            let (offer, pkt) = offered(&state, &srv_cfg, &good_cert, TINY_PNG).await;
            let cli_cfg =
                tls::build_client_config(good_cert.clone(), good_key).expect("good client");
            let got = payload::fetch(
                cli_cfg,
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                srv_cert.as_ref(),
                &pkt,
                1024,
                &limits,
            )
            .await
            .expect("fetch tiny.png");
            assert_eq!(got, TINY_PNG);
            offer.await.expect("join").expect("offer ok");
        }

        // Attack 3: Wrong valid certificate receives zero bytes.
        {
            let (offer, pkt) = offered(&state, &srv_cfg, &good_cert, TINY_PNG).await;
            let port = pkt.payload_port().expect("port");
            let wrong_cli = raw_client_cfg(matching_ck(wrong_cert, wrong_key));
            let tcp = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                .await
                .expect("tcp");
            let mut got = Vec::new();
            if let Ok(mut tls_s) = TlsConnector::from(wrong_cli)
                .connect(tls::peer_server_name(IpAddr::V4(Ipv4Addr::LOCALHOST)), tcp)
                .await
            {
                let _ = tls_s.read_to_end(&mut got).await;
            }
            assert!(got.is_empty(), "wrong cert must receive 0 bytes");
            assert!(matches!(
                offer.await.expect("join"),
                Err(PayloadError::CertMismatch)
            ));
        }

        // Attack 4: Stolen paired certificate with unrelated private key fails handshake.
        {
            let (offer, pkt) = offered(&state, &srv_cfg, &good_cert, TINY_PNG).await;
            let port = pkt.payload_port().expect("port");
            let stolen_cli = raw_client_cfg(make_mismatched_certified_key(good_cert));
            let tcp = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                .await
                .expect("tcp");
            let hs = TlsConnector::from(stolen_cli)
                .connect(tls::peer_server_name(IpAddr::V4(Ipv4Addr::LOCALHOST)), tcp)
                .await;
            if let Ok(mut tls_s) = hs {
                let mut got = Vec::new();
                let _ = tls_s.read_to_end(&mut got).await;
                assert!(got.is_empty(), "stolen cert must receive 0 bytes");
            }
            assert!(offer.await.expect("join").is_err());
        }
    }));
}

#[test]
fn offer_closes_wrong_source_ip_and_serves_right_ip() {
    // Check whether binding 127.0.0.2 is permitted on this host (standard on Linux, not macOS).
    let probe = std::net::TcpListener::bind("127.0.0.2:0");
    if probe.is_err() {
        println!(
            "offer_closes_wrong_source_ip_and_serves_right_ip: skipped (127.0.0.2 not bindable)"
        );
        return;
    }
    drop(probe);

    let (pmin, pmax) = pick_free_port_range(2);
    let limits = limits((pmin, pmax), Duration::from_secs(5));
    let rt = runtime();
    let local = LocalSet::new();

    rt.block_on(local.run_until(async move {
        let (srv_cert, srv_key) = make_cert_with_cn("44440000444400004444000044440000");
        let (good_cert, good_key) = make_cert_with_cn("55550000555500005555000055550000");
        let srv_cfg = tls::build_server_config(srv_cert.clone(), srv_key).expect("srv cfg");
        let cli_cfg = tls::build_client_config(good_cert.clone(), good_key).expect("cli cfg");
        let state = Rc::new(PayloadState::new(limits));
        let (offer, pkt) = offered(&state, &srv_cfg, &good_cert, TINY_PNG).await;
        let port = pkt.payload_port().expect("port");

        // Wrong source IP (127.0.0.2) must be closed with zero bytes.
        let sock = TcpSocket::new_v4().expect("sock");
        sock.bind("127.0.0.2:0".parse().expect("bind 127.0.0.2"))
            .expect("bind");
        let mut wrong_stream = sock
            .connect(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)))
            .await
            .expect("connect from 127.0.0.2");
        let mut buf = [0u8; 16];
        let n = tokio::time::timeout(Duration::from_secs(1), wrong_stream.read(&mut buf))
            .await
            .expect("closed promptly")
            .unwrap_or(0);
        assert_eq!(n, 0, "wrong source IP must receive 0 bytes and close");

        // Right source IP (127.0.0.1) still succeeds.
        let got = payload::fetch(
            cli_cfg,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            srv_cert.as_ref(),
            &pkt,
            1024,
            &limits,
        )
        .await
        .expect("right IP fetch");
        assert_eq!(got, TINY_PNG);
        offer.await.expect("join").expect("offer ok");
    }));
}

#[test]
fn short_payload_errors_and_extra_bytes_are_stopped() {
    let (pmin, pmax) = pick_free_port_range(2);
    let limits = limits((pmin, pmax), Duration::from_secs(5));
    let rt = runtime();
    let local = LocalSet::new();

    rt.block_on(local.run_until(async move {
        let (srv_cert, srv_key) = make_cert_with_cn("66660000666600006666000066660000");
        let (cli_cert, cli_key) = make_cert_with_cn("77770000777700007777000077770000");
        let srv_cfg = tls::build_server_config(srv_cert.clone(), srv_key).expect("srv");
        let cli_cfg = tls::build_client_config(cli_cert, cli_key).expect("cli");

        // Short payload: sender closes after half.
        {
            let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, pmin))
                .await
                .expect("bind");
            let srv = Arc::clone(&srv_cfg);
            let task = tokio::task::spawn_local(async move {
                let (s, _) = listener.accept().await.expect("accept");
                let mut tls_s = TlsAcceptor::from(srv).accept(s).await.expect("tls");
                tls_s
                    .write_all(&TINY_PNG[..TINY_PNG.len() / 2])
                    .await
                    .expect("write half");
                tls_s.shutdown().await.expect("shutdown");
            });
            let mut pkt = Packet::clipboard_file("short.png");
            pkt.with_payload_info(TINY_PNG.len() as u64, pmin);
            let err = payload::fetch(
                Arc::clone(&cli_cfg),
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                srv_cert.as_ref(),
                &pkt,
                1024,
                &limits,
            )
            .await
            .expect_err("short payload must error");
            assert!(matches!(err, PayloadError::Truncated { .. }));
            task.await.expect("join");
        }

        // Extra bytes: receiver stops at payloadSize and ignores the rest.
        {
            let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, pmax))
                .await
                .expect("bind");
            let srv = Arc::clone(&srv_cfg);
            let task = tokio::task::spawn_local(async move {
                let (s, _) = listener.accept().await.expect("accept");
                let mut tls_s = TlsAcceptor::from(srv).accept(s).await.expect("tls");
                let mut extra = TINY_PNG.to_vec();
                extra.extend_from_slice(&[0xAA; 1024]);
                let _ = tls_s.write_all(&extra).await;
                let _ = tls_s.shutdown().await;
            });
            let mut pkt = Packet::clipboard_file("extra.png");
            pkt.with_payload_info(TINY_PNG.len() as u64, pmax);
            let got = payload::fetch(
                cli_cfg,
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                srv_cert.as_ref(),
                &pkt,
                1024,
                &limits,
            )
            .await
            .expect("extra bytes trimmed at payloadSize");
            assert_eq!(got, TINY_PNG);
            task.await.expect("join");
        }
    }));
}

/// A firewall may accept the connection and never tell the program behind it.
#[test]
fn a_silent_sender_is_reported() {
    let (pmin, pmax) = pick_free_port_range(1);
    let d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        allow: &["clipboard"],
        ..Default::default()
    });

    let peer = RawLinkPeer::connect_and_pair(&d, "77770000777700007777000077770000", "SilentPeer");
    let _listener =
        std::net::TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, pmin)).expect("bind");
    let mut pkt = Packet::clipboard_file("1.png");
    pkt.with_payload_info(TINY_PNG.len() as u64, pmin);
    peer.send(&pkt);

    wait_until("a note about the firewall", || {
        let status = d.ipc_call("clipboard", Map::new()).result.expect("status");
        let note = status["notes"][0].as_str().unwrap_or("");
        let is_its = status["notesOf"][0] == "77770000777700007777000077770000";
        note.starts_with("SilentPeer sent an image") && note.contains("firewall") && is_its
    });
    // The next copy of the same device ends it.
    peer.send(&Packet::clipboard("later"));
    wait_until("no note any more", || {
        let status = d.ipc_call("clipboard", Map::new()).result.expect("status");
        status["notes"] == serde_json::json!([])
    });
}

#[test]
fn oversized_declaration_and_out_of_range_port_not_fetched() {
    let (pmin, pmax) = pick_free_port_range(2);
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        allow: &["clipboard"],
        ..Default::default()
    });

    let peer =
        RawLinkPeer::connect_and_pair(&d, "88880000888800008888000088880000", "OversizePeer");
    let listener =
        std::net::TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, pmin)).expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");

    // 11 MiB exceeds default maxImageMB (10).
    let mut pkt = Packet::clipboard_file("huge.png");
    pkt.with_payload_info(11 * 1024 * 1024, pmin);
    peer.send(&pkt);

    let deadline = Instant::now() + Duration::from_millis(400);
    while Instant::now() < deadline {
        assert!(
            listener.accept().is_err(),
            "daemon must not connect for oversized payloadSize"
        );
        thread::sleep(Duration::from_millis(20));
    }
    d.stop();

    // Test #10: Port outside 1739-1764 refused in normal mode before connecting.
    let normal_limits = PayloadLimits::default();
    let rt = runtime();
    let (srv_cert, _) = make_cert_with_cn("99990000999900009999000099990000");
    let (cli_cert, cli_key) = make_cert_with_cn("99991111999911119999111199991111");
    let cli_cfg = tls::build_client_config(cli_cert, cli_key).expect("cli");
    for bad_port in [0u16, 1738, 1765, 25000] {
        let mut p = Packet::clipboard_file("port.png");
        p.with_payload_info(TINY_PNG.len() as u64, bad_port);
        let err = rt
            .block_on(payload::fetch(
                Arc::clone(&cli_cfg),
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                srv_cert.as_ref(),
                &p,
                1024,
                &normal_limits,
            ))
            .expect_err("out-of-range port must be refused");
        assert!(matches!(err, PayloadError::InvalidPort(Some(x)) if x == bad_port));
    }
}

#[test]
fn offer_timeout_closes_listener_and_a_fifth_offer_waits() {
    let (pmin, pmax) = pick_free_port_range(5);
    let rt = runtime();
    let local = LocalSet::new();

    rt.block_on(local.run_until(async move {
        let (srv_cert, srv_key) = make_cert_with_cn("abab0000abab0000abab0000abab0000");
        let (cli_cert, _cli_key) = make_cert_with_cn("cdcd0000cdcd0000cdcd0000cdcd0000");
        let srv_cfg = tls::build_server_config(srv_cert, srv_key).expect("srv");

        // Test #8: Unfetched offer times out after 500 ms and closes listener.
        {
            let limits = limits((pmin, pmax), Duration::from_millis(500));
            let state = Rc::new(PayloadState::new(limits));
            let (tx, mut rx) = mpsc::unbounded_channel();
            let start = Instant::now();
            let res = payload::offer(
                Arc::clone(&srv_cfg),
                &state,
                OfferTarget {
                    peer_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    cert_der: cli_cert.as_ref().to_vec(),
                    tx,
                },
                Packet::clipboard_file("timeout.png"),
                Rc::from(TINY_PNG),
                pending(),
            )
            .await;
            assert!(matches!(res, Err(PayloadError::Timeout)));
            assert!(start.elapsed() >= Duration::from_millis(450));
            let LinkMsg::Send(pkt) = rx.recv().await.expect("pkt") else {
                panic!("expected Send");
            };
            let port = pkt.payload_port().expect("port");
            // A program that another test starts right now shares the port for an instant.
            let closed = async {
                while TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                    .await
                    .is_ok()
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            };
            // Windows asks a closed port again and again for 2 s.
            tokio::time::timeout(Duration::from_secs(10), closed)
                .await
                .expect("listener must be closed after timeout");
            assert_eq!(state.open_offers(), 0);
        }

        // Test #9: Four offers open at once; the fifth waits for a place, or gives up for something newer.
        {
            let limits = limits((pmin, pmax), Duration::from_millis(400));
            let state = Rc::new(PayloadState::new(limits));
            let mut handles = Vec::new();
            for _ in 0..4 {
                handles.push(offered(&state, &srv_cfg, &cli_cert, TINY_PNG).await.0);
            }
            assert_eq!(state.open_offers(), 4);

            let (tx5, mut rx5) = mpsc::unbounded_channel();
            let fifth = |newer: Pin<Box<dyn Future<Output = ()>>>| {
                let to = OfferTarget {
                    peer_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    cert_der: cli_cert.to_vec(),
                    tx: tx5.clone(),
                };
                let packet = Packet::clipboard_file("5.png");
                payload::offer(
                    Arc::clone(&srv_cfg),
                    &state,
                    to,
                    packet,
                    Rc::from(TINY_PNG),
                    newer,
                )
            };
            let old = fifth(Box::pin(std::future::ready(()))).await;
            assert!(matches!(old, Err(PayloadError::Outdated)));
            assert!(rx5.try_recv().is_err(), "nobody hears of it");
            let waited = fifth(Box::pin(pending())).await;
            assert!(matches!(waited, Err(PayloadError::Timeout)));
            assert!(rx5.try_recv().is_ok(), "its turn came");

            for h in handles {
                let _ = h.await;
            }
            assert_eq!(state.open_offers(), 0);
        }
    }));
}

// Review fix, PR #12: the daemon, as the fetching side, must refuse a payload server whose
// certificate is valid (its handshake signature checks out) but is not the paired link's.
#[test]
fn fetch_refuses_payload_server_with_other_valid_cert() {
    let (pmin, pmax) = pick_free_port_range(2);
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        allow: &["clipboard"],
        ..Default::default()
    });

    let peer = RawLinkPeer::connect_and_pair(&d, "bbbb1111111111111111111111111111", "PayloadPeer");
    let data = deterministic_png_payload(4096);

    // A different, self-consistent certificate (its own key), so only the pin can reject it.
    let (other_cert, other_key) = make_cert_with_cn("bbbb1111111111111111111111111111");
    let listener = std::net::TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, pmin))
        .expect("bind payload server");
    let server_cfg = raw_server_cfg(other_cert, other_key);
    let data_for_srv = data.clone();
    let srv_thread = thread::spawn(move || {
        let rt = runtime();
        rt.block_on(async move {
            listener.set_nonblocking(true).expect("nonblocking");
            let listener = TcpListener::from_std(listener).expect("tokio listener");
            if let Ok(Ok((stream, _))) =
                tokio::time::timeout(Duration::from_secs(5), listener.accept()).await
                && let Ok(mut tls) = TlsAcceptor::from(server_cfg).accept(stream).await
            {
                let _ = tls.write_all(&data_for_srv).await;
                let _ = tls.shutdown().await;
            }
        });
    });

    let mut pkt = Packet::clipboard_file("1700000000003.png");
    pkt.with_payload_info(data.len() as u64, pmin);
    peer.send(&pkt);
    srv_thread.join().expect("server thread joined");
    thread::sleep(Duration::from_millis(500));

    d.stop();
    assert!(
        !d.stderr_text().contains("clipboard: received image"),
        "the daemon accepted a payload from a server with the wrong certificate:\n{}",
        d.stderr_text()
    );
}

/// The daemon hung up at once, and not because the other side did not answer for 5 s: of that it tells. So a test can
/// wait longer than that, for a slow computer.
fn nothing_was_given_up(mut d: DaemonGuard) {
    d.stop();
    let log = d.stderr_text();
    assert!(!log.contains("image fetch from"), "{log}");
}

// No backend runs here, as without a desktop: the transfer must end all the same.
#[test]
fn turning_off_ends_a_running_transfer() {
    let (pmin, pmax) = pick_free_port_range(1);
    let d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        ..Default::default()
    });
    let mut peer =
        RawLinkPeer::connect_and_pair(&d, "bbbb1111111111111111111111111111", "SlowPeer");
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, pmin)).expect("bind");
    for switch in ["clipboard-images", "clipboard"] {
        peer.choose(&d, "allow", &["clipboard-images"]);
        let mut pkt = Packet::clipboard_file("slow.png");
        pkt.with_payload_info(TINY_PNG.len() as u64, pmin);
        peer.send(&pkt);
        // The daemon starts its handshake, and gets no answer.
        let (mut conn, _) = listener.accept().expect("accept");
        conn.set_read_timeout(Some(WAIT_TIMEOUT)).expect("timeout");
        d.choose("deny", &peer.id, &[switch]);
        let ended = std::io::copy(&mut conn, &mut std::io::sink());
        assert!(ended.is_ok(), "{switch} denied: {ended:?}");
    }
    nothing_was_given_up(d);
}

/// Images stay on for the other device, so the end of the feature is not what ends the transfer.
#[test]
fn denying_images_ends_a_transfer_also_if_another_device_keeps_them() {
    let (pmin, pmax) = pick_free_port_range(1);
    let d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        allow: &["clipboard"],
        ..Default::default()
    });
    let keeps = RawLinkPeer::connect_and_pair(&d, "aaaa1111111111111111111111111111", "Keeps");
    let loses = RawLinkPeer::connect_and_pair(&d, "bbbb1111111111111111111111111111", "Loses");
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, pmin)).expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    // The daemon starts its handshake, and gets no answer.
    let is_fetching = |peer: &RawLinkPeer| {
        let mut pkt = Packet::clipboard_file("slow.png");
        pkt.with_payload_info(TINY_PNG.len() as u64, pmin);
        peer.send(&pkt);
        let (conn, _) = common::until_some("the fetch", || listener.accept().ok());
        conn.set_nonblocking(false).expect("blocking");
        conn.set_read_timeout(Some(WAIT_TIMEOUT)).expect("timeout");
        conn
    };
    let mut conn = is_fetching(&loses);
    d.choose("deny", &loses.id, &["clipboard-images"]);
    let ended = std::io::copy(&mut conn, &mut std::io::sink());
    assert!(ended.is_ok(), "{ended:?}");
    let _still = is_fetching(&keeps);
    nothing_was_given_up(d);
}

/// Otherwise one device could make us hold any number of images at the same time.
#[test]
fn a_new_image_ends_the_fetch_of_the_last_one() {
    let (pmin, pmax) = pick_free_port_range(1);
    let d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        allow: &["clipboard"],
        ..Default::default()
    });
    let peer = RawLinkPeer::connect_and_pair(&d, "bbbb1111111111111111111111111111", "SlowPeer");
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, pmin)).expect("bind");
    let mut fetches = [1, 2].map(|_| {
        let mut pkt = Packet::clipboard_file("1.png");
        pkt.with_payload_info(TINY_PNG.len() as u64, pmin);
        peer.send(&pkt);
        let (conn, _) = listener.accept().expect("accept");
        conn.set_read_timeout(Some(Duration::from_millis(500)))
            .expect("timeout");
        conn
    });
    // The daemon ends the old one before it calls for the new one, and answers this later. So however slow the computer
    // is, the old one has ended now.
    d.devices_json();
    let ended = fetches.each_mut().map(|conn| {
        let end = std::io::copy(conn, &mut std::io::sink());
        end.map_err(|e| e.kind())
    });
    assert!(ended[0].is_ok(), "{ended:?}");
    assert!(matches!(ended[1], Err(WouldBlock | TimedOut)), "{ended:?}");
}

/// The connection came about, so no firewall is in the way.
#[test]
fn a_firewall_is_not_blamed_for_a_broken_connection() {
    let (pmin, pmax) = pick_free_port_range(1);
    let d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        log_filter: Some("debug".to_owned()),
        allow: &["clipboard"],
        ..Default::default()
    });

    let peer = RawLinkPeer::connect_and_pair(&d, "77770000777700007777000077770000", "BrokenPeer");
    let listener =
        std::net::TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, pmin)).expect("bind");
    let mut pkt = Packet::clipboard_file("1.png");
    pkt.with_payload_info(TINY_PNG.len() as u64, pmin);
    peer.send(&pkt);
    drop(listener.accept().expect("accept"));

    wait_until("the end of the fetch", || {
        d.stderr_text().contains("image fetch from")
    });
    let status = d.ipc_call("clipboard", Map::new()).result.expect("status");
    assert!(
        !status["notes"].to_string().contains("firewall"),
        "{status}"
    );
}
