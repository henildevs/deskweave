// SPDX-License-Identifier: GPL-3.0-only

#![cfg(feature = "kvm")]
// Most tests here need Linux; elsewhere their helpers have no user.
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

#[cfg(windows)]
#[path = "kvm/windows.rs"]
mod by_windows;
mod common;
#[cfg(target_os = "linux")]
#[path = "kvm/sway.rs"]
mod on_sway;

use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use common::peer::{AcceptAnyCert, make_cert_with_cn, ring_provider};
use common::watcher::Watcher;
use common::{DaemonGuard, DaemonOptions, wait_until};
use deskweave::kvm::lane::{self, EventKind, InputEvent, LaneBody, LaneKey, ScrollAxis, TlsRole};
use deskweave::packet::{self, Packet};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::TlsAcceptor;

static KVM_LOCK: Mutex<()> = Mutex::new(());

fn kvm_mode() -> Option<String> {
    match std::env::var("DESKWEAVE_TEST_KVM").ok() {
        Some(v) if matches!(v.as_str(), "x11" | "wayland" | "macos" | "windows") => Some(v),
        _ => None,
    }
}

fn require_specific(test_name: &str, expected: &str) -> bool {
    match kvm_mode() {
        Some(ref v) if v == expected => true,
        _ => {
            println!("{test_name}: skipped (requires DESKWEAVE_TEST_KVM={expected})");
            false
        }
    }
}

/// Its devices may control this computer.
fn start_daemon() -> DaemonGuard {
    DaemonGuard::start(DaemonOptions {
        allow: &["be-controlled"],
        ..DaemonOptions::default()
    })
}

fn get_kvm_status(daemon: &DaemonGuard) -> Value {
    let resp = daemon.ipc_call("kvm", Map::new());
    assert!(resp.ok, "kvm status failed: {:?}", resp.error);
    resp.result.expect("kvm result")
}

/// Who stands still says so, and does not hold the test for ever.
async fn soon<T>(what: &str, comes: impl Future<Output = T>) -> T {
    let limit = Duration::from_secs(20);
    let come = tokio::time::timeout(limit, comes).await;
    come.unwrap_or_else(|_| panic!("{what} does not come"))
}

struct PairedPeer {
    id: String,
    cert: (CertificateDer<'static>, PrivateKeyDer<'static>),
    version: &'static rustls::SupportedProtocolVersion,
    rt: tokio::runtime::Runtime,
    reader: BufReader<tokio::io::ReadHalf<tokio_rustls::server::TlsStream<TcpStream>>>,
    writer: tokio::io::WriteHalf<tokio_rustls::server::TlsStream<TcpStream>>,
    tx_key: LaneKey,
    rx_key: LaneKey,
    udp: UdpSocket,
    tx_seq: u64,
}

impl PairedPeer {
    fn connect_and_pair(daemon: &DaemonGuard, peer_id: &str) -> Self {
        Self::connect_with(daemon, peer_id, &rustls::version::TLS13)
    }

    fn connect_with(
        daemon: &DaemonGuard,
        peer_id: &str,
        version: &'static rustls::SupportedProtocolVersion,
    ) -> Self {
        let cert = make_cert_with_cn(peer_id);
        let mut peer = common::until_some("a link", || {
            Self::try_connect(daemon, peer_id, &cert, version, || {})
        });
        peer.pair(daemon);
        if !daemon.allow.is_empty() {
            daemon.choose("allow", peer_id, daemon.allow);
            peer.connect_again(daemon);
        }
        peer
    }

    fn connect_again(&mut self, daemon: &DaemonGuard) {
        self.connect_again_while(daemon, || {});
    }

    /// `starting` runs when the daemon has sent its lists, but has no link yet.
    fn connect_again_while(&mut self, daemon: &DaemonGuard, starting: impl Fn()) {
        *self = common::until_some("a new link", || {
            Self::try_connect(daemon, &self.id, &self.cert, self.version, &starting)
        });
        daemon.wait_for_link(&self.id);
    }

    /// None if the daemon does not take the call.
    fn try_connect(
        daemon: &DaemonGuard,
        peer_id: &str,
        cert: &(CertificateDer<'static>, PrivateKeyDer<'static>),
        version: &'static rustls::SupportedProtocolVersion,
        starting: impl Fn(),
    ) -> Option<Self> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .expect("build tokio rt");

        let (cert_der, key_der) = (cert.0.clone(), cert.1.clone_key());
        let provider = Arc::new(ring_provider());
        let server_cfg = Arc::new(
            ServerConfig::builder_with_provider(Arc::clone(&provider))
                .with_protocol_versions(&[version])
                .expect("tls versions")
                .with_client_cert_verifier(Arc::new(AcceptAnyCert(provider)))
                .with_single_cert(vec![cert_der], key_der)
                .expect("server cfg"),
        );

        let daemon_addr: SocketAddr = format!("127.0.0.1:{}", daemon.tcp_port)
            .parse()
            .expect("daemon addr");

        let (reader, writer, lane_keys) = rt.block_on(async {
            let mut tcp = TcpStream::connect(daemon_addr).await.expect("connect tcp");
            let conn_id = Packet::connection_identity(peer_id, "TestPeer", None);
            tcp.write_all(&packet::encode(&conn_id))
                .await
                .expect("write conn id");
            tcp.flush().await.expect("flush conn id");

            let acceptor = TlsAcceptor::from(server_cfg);
            let tls = soon("the TLS of Weave", acceptor.accept(tcp)).await.ok()?;

            let mut exported = [0u8; lane::EXPORTER_LEN];
            tls.get_ref()
                .1
                .export_keying_material(&mut exported, lane::EXPORTER_LABEL, None)
                .expect("export lane keys");
            let keys = lane::split_exporter_keys(&exported, TlsRole::Server);

            let (read_half, mut writer) = tokio::io::split(tls);
            let mut reader = BufReader::new(read_half);
            let mut line = String::new();
            let read = soon("the identity of Weave", reader.read_line(&mut line)).await;
            read.ok().filter(|n| *n > 0)?;
            starting();
            let enc_id =
                Packet::encrypted_identity(peer_id, "TestPeer", "desktop", &common::capabilities());
            writer.write_all(&packet::encode(&enc_id)).await.ok()?;
            writer.flush().await.ok()?;
            Some((reader, writer, keys))
        })?;

        let udp = UdpSocket::bind("127.0.0.1:0").expect("bind peer udp");
        udp.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("udp read timeout");

        let tx_key = LaneKey::new(&lane_keys.tx);
        let rx_key = LaneKey::new(&lane_keys.rx);
        Some(Self {
            id: peer_id.to_owned(),
            cert: (cert.0.clone(), cert.1.clone_key()),
            version,
            rt,
            reader,
            writer,
            tx_key,
            rx_key,
            udp,
            tx_seq: 0,
        })
    }

    fn pair(&mut self, daemon: &DaemonGuard) {
        let peer_id = &*self.id.clone();
        // Wait until daemon sees the peer, then pair it via CLI.
        wait_until("daemon sees peer", || daemon.find_device(peer_id).is_some());
        let out = daemon.run_cli(&["pair", peer_id]);
        assert!(
            out.status.success(),
            "pair failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        // Read pair request packet and accept it.
        assert_eq!(self.read_packet().packet_type, packet::TYPE_PAIR);
        self.send_packet(&Packet::pair_accept());
        wait_until("peer is paired", || {
            daemon
                .find_device(peer_id)
                .and_then(|d| d.get("paired").and_then(Value::as_bool))
                == Some(true)
        });
    }

    /// Sends PING; the lane number of the PONG.
    fn ping(&mut self, lane_port: u16) -> u64 {
        self.send_lane(lane_port, &LaneBody::Ping { t_us: 424242 });
        let mut buf = [0u8; 128];
        let (n, _) = self.udp.recv_from(&mut buf).expect("a PONG");
        let (seq, pong) = self.rx_key.open_body(&buf[..n]).expect("open pong");
        assert_eq!(pong, LaneBody::Pong { t_us: 424242 });
        seq
    }

    fn gets_no_pong(&mut self, lane_port: u16) -> bool {
        self.send_lane(lane_port, &LaneBody::Ping { t_us: 1 });
        let short = Some(Duration::from_millis(200));
        self.udp.set_read_timeout(short).expect("timeout");
        self.udp.recv_from(&mut [0u8; 64]).is_err()
    }

    fn udp_port(&self) -> u16 {
        self.udp.local_addr().expect("udp local addr").port()
    }

    fn send_packet(&mut self, pkt: &Packet) {
        let bytes = packet::encode(pkt);
        self.rt.block_on(async {
            self.writer.write_all(&bytes).await.expect("write pkt");
            self.writer.flush().await.expect("flush pkt");
        });
    }

    /// The next one that is about the mouse: the colour can come at any time.
    fn read_packet(&mut self) -> Packet {
        self.read_packet_within(Duration::from_secs(2))
    }

    fn read_packet_within(&mut self, limit: Duration) -> Packet {
        let mut line = Vec::new();
        self.rt.block_on(async {
            let n = tokio::time::timeout(limit, self.reader.read_until(b'\n', &mut line))
                .await
                .expect("timeout reading packet")
                .expect("read packet");
            assert!(n > 0, "unexpected EOF from daemon");
        });
        let packet = packet::decode(&line).expect("decode packet");
        // Both are told at the start of a link, and are no answer to anything here.
        if [packet::TYPE_COLOUR, packet::TYPE_KVM_PLACE].contains(&&*packet.packet_type) {
            return self.read_packet_within(limit);
        }
        packet
    }

    fn send_lane(&mut self, target_port: u16, body: &LaneBody) -> Vec<u8> {
        self.tx_seq += 1;
        let dg = self
            .tx_key
            .seal_body(self.tx_seq, body)
            .expect("seal lane body");
        self.udp
            .send_to(
                &dg,
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), target_port),
            )
            .expect("send lane dg");
        dg
    }

    fn enter_and_get_lane_port(&mut self, route: u32, edge: &str, position: f64) -> u16 {
        self.asks_to_enter(route, edge, position);
        self.is_let_in()
    }

    fn asks_to_enter(&mut self, route: u32, edge: &str, position: f64) {
        let mut body = Map::new();
        body.insert("route".to_owned(), json!(route));
        body.insert("edge".to_owned(), json!(edge));
        body.insert("position".to_owned(), json!(position));
        body.insert("lanePort".to_owned(), json!(self.udp_port()));
        self.send_packet(&Packet::new(packet::TYPE_KVM_ENTER, body));
    }

    fn is_let_in(&mut self) -> u16 {
        let reply = self.read_packet();
        assert_eq!(reply.packet_type, packet::TYPE_KVM_LANE);
        reply.body_u16("lanePort").expect("lanePort in reply")
    }
}

#[cfg(target_os = "linux")]
fn x11_mouse_location() -> (i32, i32) {
    let out = Command::new("xdotool")
        .args(["getmouselocation", "--shell"])
        .output()
        .expect("run xdotool getmouselocation");
    assert!(
        out.status.success(),
        "xdotool failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    let mut x = None;
    let mut y = None;
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("X=") {
            x = v.trim().parse::<i32>().ok();
        } else if let Some(v) = line.strip_prefix("Y=") {
            y = v.trim().parse::<i32>().ok();
        }
    }
    (
        x.expect("X in xdotool output"),
        y.expect("Y in xdotool output"),
    )
}

#[cfg(target_os = "linux")]
fn x11_wait_mouse_near(target: (i32, i32), tol: i32) {
    // A slow machine takes its time, but it goes on moving.
    let end = Instant::now() + Duration::from_secs(90);
    let mut last = (x11_mouse_location(), Instant::now());
    loop {
        let cur = x11_mouse_location();
        if cur != last.0 {
            last = (cur, Instant::now());
        }
        if (cur.0 - target.0).abs() <= tol && (cur.1 - target.1).abs() <= tol {
            return;
        }
        if last.1.elapsed() > Duration::from_secs(10) || Instant::now() > end {
            panic!("mouse did not reach {target:?} within tol {tol}; last={cur:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(target_os = "linux")]
fn x11_key_pressed(evdev_code: u16) -> bool {
    use x11rb::protocol::xproto::ConnectionExt as _;
    use x11rb::rust_connection::RustConnection;
    let xkey = evdev_code + 8;
    let (conn, _) = RustConnection::connect(None).expect("x11 connect");
    let map = conn
        .query_keymap()
        .expect("query_keymap")
        .reply()
        .expect("query_keymap reply")
        .keys;
    let byte = usize::from(xkey / 8);
    let bit = xkey % 8;
    (map[byte] & (1u8 << bit)) != 0
}

#[cfg(target_os = "linux")]
fn x11_screen_size() -> (i32, i32) {
    use x11rb::connection::Connection as _;
    use x11rb::rust_connection::RustConnection;
    let (conn, screen_num) = RustConnection::connect(None).expect("x11 connect");
    let screen = &conn.setup().roots[screen_num];
    (
        i32::from(screen.width_in_pixels),
        i32::from(screen.height_in_pixels),
    )
}

#[cfg(target_os = "linux")]
fn read_thread_count(pid: u32) -> usize {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).expect("read /proc/pid/status");
    status
        .lines()
        .find_map(|l| l.strip_prefix("Threads:"))
        .expect("Threads line")
        .trim()
        .parse::<usize>()
        .expect("parse thread count")
}

#[test]
fn kvm_is_off_until_a_device_may_use_it() {
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut daemon = DaemonGuard::start(DaemonOptions::default());
    let is_off = || {
        let status = get_kvm_status(&daemon);
        assert_eq!(status["receive"], false);
        assert_eq!(status["backend"], "none");
        assert_eq!(status["lanePort"], 0);
        assert_eq!(status["sessions"], json!([]));
    };
    is_off();
    let _peer = PairedPeer::connect_and_pair(&daemon, "0023456789abcdef0123456789abcdef");
    is_off();
    let old = Map::from_iter([("receive".to_owned(), json!(true))]);
    assert!(!daemon.ipc_call("kvm", old).ok, "a switch for all devices");
    is_off();

    let status_off = daemon.run_cli(&["kvm"]);
    assert!(status_off.status.success());
    assert!(String::from_utf8_lossy(&status_off.stdout).contains("receive off"));
    let _ = daemon.stop();
}

#[cfg(target_os = "linux")]
#[test]
fn kvm_x11_warp_move_button_and_key() {
    if !require_specific("kvm_x11_warp_move_button_and_key", "x11") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut daemon = start_daemon();
    let mut peer = PairedPeer::connect_and_pair(&daemon, "0123456789abcdef0123456789abcdef");
    let status = get_kvm_status(&daemon);
    assert_eq!(status["backend"], "x11", "expected x11 backend: {status}");
    let daemon_port = u16::try_from(status["lanePort"].as_u64().expect("lanePort")).expect("u16");
    assert!(daemon_port > 0);
    // One more is there while something is written.
    wait_until("one thread", || {
        read_thread_count(daemon.pid().expect("pid")) == 1
    });

    let (_w, h) = x11_screen_size();
    let expected_y = ((h - 1) as f64 * 0.5).round() as i32;

    // Create an X11 test window to observe ButtonPress/ButtonRelease and KeyPress/KeyRelease.
    let (conn, screen_num) = x11rb::rust_connection::RustConnection::connect(None).expect("x11");
    let root = conn.setup().roots[screen_num].root;
    let win = conn.generate_id().expect("win id");
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{
        ConnectionExt as _, CreateWindowAux, EventMask, InputFocus, WindowClass,
    };
    conn.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        win,
        root,
        0,
        0,
        640,
        480,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new().event_mask(
            EventMask::BUTTON_PRESS
                | EventMask::BUTTON_RELEASE
                | EventMask::KEY_PRESS
                | EventMask::KEY_RELEASE,
        ),
    )
    .expect("create test window");
    conn.map_window(win).expect("map window");
    conn.set_input_focus(InputFocus::POINTER_ROOT, win, x11rb::CURRENT_TIME)
        .expect("focus window");
    conn.flush().expect("flush");

    let lane_port = peer.enter_and_get_lane_port(1, "left", 0.5);
    assert_eq!(lane_port, daemon_port);
    x11_wait_mouse_near((1, expected_y), 1);

    // Move totals via UDP input lane.
    peer.send_lane(
        lane_port,
        &LaneBody::Move {
            route: 1,
            move_seq: 1,
            event_seq: 0,
            dx: 40.0,
            dy: -20.0,
        },
    );
    x11_wait_mouse_near((41, expected_y - 20), 1);

    // PING -> PONG round trip over UDP lane.
    assert_eq!(peer.ping(lane_port), 1);

    // Button press + release and key press + release via UDP lane.
    peer.send_lane(
        lane_port,
        &LaneBody::Events {
            route: 1,
            events: vec![
                InputEvent {
                    seq: 1,
                    fence_move: 1,
                    fence_dx: 40.0,
                    fence_dy: -20.0,
                    kind: EventKind::Button {
                        code: 272,
                        pressed: true,
                    },
                },
                InputEvent {
                    seq: 2,
                    fence_move: 1,
                    fence_dx: 40.0,
                    fence_dy: -20.0,
                    kind: EventKind::Button {
                        code: 272,
                        pressed: false,
                    },
                },
                InputEvent {
                    seq: 3,
                    fence_move: 1,
                    fence_dx: 40.0,
                    fence_dy: -20.0,
                    kind: EventKind::Key {
                        code: 30, // KEY_A -> X keycode 38
                        pressed: true,
                    },
                },
                InputEvent {
                    seq: 4,
                    fence_move: 1,
                    fence_dx: 40.0,
                    fence_dy: -20.0,
                    kind: EventKind::Key {
                        code: 30,
                        pressed: false,
                    },
                },
                InputEvent {
                    seq: 5,
                    fence_move: 1,
                    fence_dx: 40.0,
                    fence_dy: -20.0,
                    kind: EventKind::Scroll {
                        axis: ScrollAxis::Vertical,
                        v120: 120,
                    },
                },
            ],
        },
    );

    let mut saw_btn_press = false;
    let mut saw_btn_release = false;
    let mut saw_key_press = false;
    let mut saw_key_release = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    while !(saw_btn_press && saw_btn_release && saw_key_press && saw_key_release) {
        while let Some(ev) = conn.poll_for_event().expect("poll x11") {
            match ev {
                x11rb::protocol::Event::ButtonPress(e) if e.detail == 1 => saw_btn_press = true,
                x11rb::protocol::Event::ButtonRelease(e) if e.detail == 1 => saw_btn_release = true,
                x11rb::protocol::Event::KeyPress(e) if e.detail == 38 => saw_key_press = true,
                x11rb::protocol::Event::KeyRelease(e) if e.detail == 38 => saw_key_release = true,
                _ => {}
            }
        }
        if Instant::now() >= deadline {
            panic!(
                "missing X11 events: btn_p={saw_btn_press} btn_r={saw_btn_release} key_p={saw_key_press} key_r={saw_key_release}"
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    // One more is there while something is written.
    wait_until("one thread", || {
        read_thread_count(daemon.pid().expect("pid")) == 1
    });
    let _ = daemon.stop();
}

#[cfg(target_os = "linux")]
#[test]
fn kvm_x11_link_loss_releases_held_key() {
    if !require_specific("kvm_x11_link_loss_releases_held_key", "x11") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut daemon = start_daemon();

    let mut peer = PairedPeer::connect_and_pair(&daemon, "1123456789abcdef0123456789abcdef");
    let lane_port = peer.enter_and_get_lane_port(2, "left", 0.5);

    peer.send_lane(
        lane_port,
        &LaneBody::Events {
            route: 2,
            events: vec![InputEvent {
                seq: 1,
                fence_move: 0,
                fence_dx: 0.0,
                fence_dy: 0.0,
                kind: EventKind::Key {
                    code: 30, // KEY_A -> X keycode 38
                    pressed: true,
                },
            }],
        },
    );
    wait_until("KEY_A is held on X11", || x11_key_pressed(30));

    // Drop the TLS link abruptly without sending leave.
    drop(peer);
    wait_until("KEY_A is released after link loss", || !x11_key_pressed(30));
    wait_until("session cleared after link loss", || {
        get_kvm_status(&daemon)["sessions"]
            .as_array()
            .is_some_and(Vec::is_empty)
    });

    let _ = daemon.stop();
}

/// Deny and unpair end the link at once, and the keys of its lane with it. The next link has new
/// ones, so no number is used twice.
#[cfg(target_os = "linux")]
#[test]
fn kvm_x11_a_device_that_loses_the_right_loses_the_lane() {
    if !require_specific("kvm_x11_loses_the_lane", "x11") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut daemon = start_daemon();
    let mut other = PairedPeer::connect_and_pair(&daemon, "4223456789abcdef0123456789abcdef");
    let id = "4123456789abcdef0123456789abcdef";
    let mut peer = PairedPeer::connect_and_pair(&daemon, id);
    for args in [&["deny", id, "be-controlled"][..], &["unpair", id]] {
        let lane_port = peer.enter_and_get_lane_port(1, "left", 0.5);
        hold_key_a(&mut peer, 1);
        assert_eq!(peer.ping(lane_port), 1);
        assert!(daemon.run_cli(args).status.success());
        // Unpairing is answered before the session ends.
        wait_until("KEY_A is released", || !x11_key_pressed(30));
        assert!(peer.gets_no_pong(lane_port), "right after {args:?}");
        // The lane is still there for the other device, on the link that it had.
        other.ping(lane_port);

        peer.connect_again(&daemon);
        assert!(peer.gets_no_pong(lane_port), "a new link after {args:?}");
        if args[0] == "unpair" {
            peer.pair(&daemon);
            assert!(peer.gets_no_pong(lane_port), "paired, but not allowed");
        }
        daemon.choose("allow", id, &["be-controlled"]);
        peer.connect_again(&daemon);
    }

    // After the last one, nothing runs.
    daemon.choose("deny", &other.id, &["be-controlled"]);
    assert_ne!(get_kvm_status(&daemon)["lanePort"], 0);
    assert!(daemon.run_cli(&["unpair", id]).status.success());
    wait_until("the lane and the backend are closed", || {
        let status = get_kvm_status(&daemon);
        (&status["lanePort"], &status["backend"]) == (&json!(0), &json!("none"))
    });
    let _ = daemon.stop();
}

/// The link has the lists from before `allow`, but the keys of the lane. After `deny` its lists are
/// right again, and it must end all the same.
#[cfg(target_os = "linux")]
#[test]
fn kvm_x11_a_right_that_came_while_the_link_started_can_be_taken_away() {
    if !require_specific("kvm_x11_right_while_starting", "x11") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut daemon = start_daemon();
    let mut other = PairedPeer::connect_and_pair(&daemon, "4223456789abcdef0123456789abcdef");
    let id = "4123456789abcdef0123456789abcdef";
    let mut peer = PairedPeer::connect_and_pair(&daemon, id);
    daemon.choose("deny", id, &["be-controlled"]);
    // After each change the daemon looks once whether the lists of the link are right.
    std::thread::sleep(Duration::from_millis(1500));
    peer.connect_again_while(&daemon, || daemon.choose("allow", id, &["be-controlled"]));
    let lane_port = peer.enter_and_get_lane_port(1, "left", 0.5);
    peer.ping(lane_port);
    daemon.choose("deny", id, &["be-controlled"]);
    wait_until("the session ends", || {
        get_kvm_status(&daemon)["sessions"] == json!([])
    });
    assert!(peer.gets_no_pong(lane_port), "denied");
    other.ping(lane_port);
    let _ = daemon.stop();
}

// To take it away must fail safe: a choice that cannot be saved is no reason to go on receiving.
#[cfg(target_os = "linux")]
#[test]
fn kvm_x11_denying_works_even_if_it_cannot_be_saved() {
    if !require_specific("kvm_x11_deny_unsaved", "x11") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut daemon = start_daemon();
    let peer = PairedPeer::connect_and_pair(&daemon, "4323456789abcdef0123456789abcdef");
    common::break_trust(&daemon);

    let args = json!({ "id": peer.id, "features": ["be-controlled"] });
    let answer = daemon.ipc_call("deny", args.as_object().expect("an object").clone());
    let warning = answer.result.expect("a result")["warning"].clone();
    assert!(warning.is_string(), "the problem is reported");
    assert_eq!(get_kvm_status(&daemon)["receive"], false);
    let _ = daemon.stop();
}

/// The longest time that the pointer stood still, while the other computer moved it all the time and the disk needed half a
/// second for each sync.
#[cfg(target_os = "linux")]
#[test]
fn kvm_x11_a_slow_disk_does_not_stop_the_pointer() {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::ConnectionExt as _;
    if !require_specific("kvm_x11_slow_disk", "x11") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut daemon = DaemonGuard::start(DaemonOptions {
        allow: &["be-controlled"],
        env: vec![("DESKWEAVE_TEST_SYNC_MS", "500".to_owned())],
        ..DaemonOptions::default()
    });
    let mut peer = PairedPeer::connect_and_pair(&daemon, "5323456789abcdef0123456789abcdef");
    let lane_port = peer.enter_and_get_lane_port(1, "left", 0.5);
    let (conn, screen) = x11rb::rust_connection::RustConnection::connect(None).expect("x11");
    let root = conn.setup().roots[screen].root;
    let place = || {
        let asked = conn.query_pointer(root).expect("ask");
        asked.reply().expect("the pointer").root_x
    };
    let (mut last, mut moved) = (place(), Instant::now());
    let (start, mut longest) = (Instant::now(), Duration::ZERO);
    let mut asked = None;
    let mut dx = 0.0;
    for move_seq in 1.. {
        // To and fro in the middle of the screen: `dx` is all since the pointer came.
        dx = if move_seq % 200 < 100 {
            dx + 2.0
        } else {
            dx - 2.0
        };
        peer.send_lane(
            lane_port,
            &LaneBody::Move {
                route: 1,
                move_seq,
                event_seq: 0,
                dx: 100.0 + dx,
                dy: 0.0,
            },
        );
        std::thread::sleep(Duration::from_millis(5));
        let now = place();
        longest = longest.max(moved.elapsed());
        if now != last {
            (last, moved) = (now, Instant::now());
        }
        if start.elapsed() > Duration::from_secs(1) && asked.is_none() {
            asked = Some(daemon.ipc_ask("settings", json!({ "name": "Slow" })));
        }
        if start.elapsed() > Duration::from_secs(4) {
            break;
        }
    }
    let saved = fs::read_to_string(daemon.config_dir.join("config.json")).expect("read");
    assert!(saved.contains("Slow"), "it was saved meanwhile");
    println!("the pointer stood still for {longest:?}");
    assert!(longest < Duration::from_millis(250), "{longest:?}");
    let _ = daemon.stop();
}

/// Another computer enters with this `capsLock`, and what it says before has been done.
#[cfg(any(target_os = "linux", windows))]
fn enter_with_caps_lock(peer: &mut PairedPeer, route: u32, caps_lock: &Value) {
    let enter = json!({"edge": "left", "position": 0.5, "capsLock": caps_lock});
    for (name, mut body, answer) in [
        (packet::TYPE_KVM_ENTER, enter, packet::TYPE_KVM_LANE),
        (packet::TYPE_KVM_PING, json!({}), packet::TYPE_KVM_PONG),
    ] {
        body["route"] = json!(route);
        let body = body.as_object().expect("an object").clone();
        peer.send_packet(&Packet::new(name, body));
        assert_eq!(peer.read_packet().packet_type, answer);
    }
}

/// With the settings that people really have for this key.
#[cfg(target_os = "linux")]
#[test]
fn kvm_x11_caps_lock_becomes_as_at_the_other_computer() {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{Allow, ConnectionExt as _, GrabMode, GrabStatus, KeyButMask};
    use x11rb::protocol::xtest::ConnectionExt as _;
    use x11rb::wrapper::ConnectionExt as _;
    const CAPS_LOCK: u8 = 58 + 8;
    const ESCAPE: u8 = 1 + 8;

    if !require_specific("kvm_x11_caps_lock", "x11") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let (conn, _) = x11rb::rust_connection::RustConnection::connect(None).expect("x11");
    let root = conn.setup().roots[0].root;
    let is_on = || {
        let pointer = conn.query_pointer(root).expect("ask").reply();
        pointer.expect("answer").mask.contains(KeyButMask::LOCK)
    };
    let by_hand = |key: u8, pressed: bool| {
        conn.xtest_fake_input(3 - u8::from(pressed), key, 0, root, 0, 0, 0)
            .expect("press");
        conn.sync().expect("sync");
    };
    // Every key comes here.
    let mode = GrabMode::ASYNC;
    let grab = conn.grab_keyboard(false, root, x11rb::CURRENT_TIME, mode, mode);
    let grab = grab.expect("ask").reply().expect("answer");
    assert_eq!(grab.status, GrabStatus::SUCCESS);
    let presses = || {
        conn.sync().expect("sync");
        let events = std::iter::from_fn(|| conn.poll_for_event().expect("x11"));
        let press = |event| match event {
            Event::KeyPress(e) => Some(e.detail),
            _ => None,
        };
        events.filter_map(press).collect::<Vec<u8>>()
    };
    let settings = |options: &str| {
        let mut command = Command::new("setxkbmap");
        command.args(["-layout", "us,ru", "-option", "", "-option", options]);
        assert!(command.status().expect("setxkbmap").success());
        presses();
    };

    let mut daemon = start_daemon();
    let mut peer = PairedPeer::connect_and_pair(&daemon, "8123456789abcdef0123456789abcdef");
    let mut route = 0;
    let mut enter = |caps_lock: Value| {
        route += 1;
        enter_with_caps_lock(&mut peer, route, &caps_lock);
        (is_on(), presses())
    };
    let (on, off) = (|| json!(true), || json!(false));
    settings("");
    assert!(!is_on());
    assert_eq!(enter(off()), (false, vec![]));
    assert_eq!(enter(on()), (true, vec![CAPS_LOCK]));
    for unknown in [Value::Null, json!(0), json!("false"), on()] {
        assert_eq!(enter(unknown), (true, vec![]));
    }
    assert_eq!(enter(off()), (false, vec![CAPS_LOCK]));

    // Somebody here holds it: that is up to them.
    by_hand(CAPS_LOCK, true);
    assert_eq!((is_on(), presses()), (true, vec![CAPS_LOCK]));
    assert_eq!(enter(off()), (true, vec![]));
    assert!(x11_key_pressed(58), "it was let go");
    by_hand(CAPS_LOCK, false);
    assert_eq!(enter(off()), (false, vec![CAPS_LOCK]));

    // Escape and Caps Lock have changed places.
    settings("caps:swapescape");
    assert_eq!(enter(on()), (true, vec![ESCAPE]));
    assert_eq!(enter(off()), (false, vec![ESCAPE]));
    // It is Escape or Ctrl, or it switches between two keyboards. No other key is Caps Lock.
    for options in ["caps:escape", "ctrl:nocaps", "grp:caps_toggle"] {
        settings(options);
        assert_eq!(enter(on()), (false, vec![]), "{options}");
    }
    settings("");
    assert_eq!(enter(on()), (true, vec![CAPS_LOCK]), "as before");
    assert_eq!(enter(off()), (false, vec![CAPS_LOCK]));
    // A program holds all keys back for a moment, as a menu may do it. Our tap comes late, and then it is wrong.
    let grab = conn.grab_keyboard(false, root, x11rb::CURRENT_TIME, mode, GrabMode::SYNC);
    let grab = grab.expect("ask").reply().expect("answer");
    assert_eq!(grab.status, GrabStatus::SUCCESS);
    assert_eq!(enter(on()), (false, vec![]));
    assert_eq!(enter(off()), (false, vec![]));
    conn.allow_events(Allow::ASYNC_KEYBOARD, x11rb::CURRENT_TIME)
        .expect("go on");
    assert_eq!((presses(), is_on()), (vec![CAPS_LOCK], true));
    assert_eq!(enter(off()), (false, vec![CAPS_LOCK]));
    assert_eq!(enter(on()), (true, vec![CAPS_LOCK]));
    assert_eq!(enter(off()), (false, vec![CAPS_LOCK]));

    // It has its name and does what Ctrl does. Nobody can see that, so it is tried once.
    settings("caps:ctrl_modifier");
    assert_eq!(enter(on()), (false, vec![CAPS_LOCK]));
    assert_eq!(enter(on()), (false, vec![]));

    // Switched by hand, that is over, and it is tried again.
    settings("");
    by_hand(CAPS_LOCK, true);
    by_hand(CAPS_LOCK, false);
    assert_eq!((is_on(), presses()), (true, vec![CAPS_LOCK]));
    assert_eq!(enter(off()), (false, vec![CAPS_LOCK]));
    assert_eq!(daemon.stop().code(), Some(0));
}

#[cfg(target_os = "linux")]
fn hold_key_a(peer: &mut PairedPeer, route: u32) {
    let Value::Object(evs) = json!({"route": route, "events": [
        {"seq": 1, "moveSeq": 0, "fence": [0, 0], "key": {"code": 30, "pressed": true}},
    ]}) else {
        unreachable!()
    };
    peer.send_packet(&Packet::new(packet::TYPE_KVM_EVENTS, evs));
    wait_until("KEY_A is held on X11", || x11_key_pressed(30));
}

/// Who asks to see this screen must not answer itself: from the question on its keys press nothing here.
#[cfg(all(target_os = "linux", feature = "screen"))]
#[test]
fn kvm_x11_who_asks_the_question_cannot_answer_it() {
    if !require_specific("kvm_x11_question", "x11") {
        return;
    }
    const ENTER: u16 = 28;
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _x11 = x11rb::rust_connection::RustConnection::connect(None).expect("x11");
    let mut daemon = DaemonGuard::start(DaemonOptions {
        allow: &["be-controlled", "screen-look"],
        ..DaemonOptions::default()
    });
    let mut peer = PairedPeer::connect_and_pair(&daemon, "6223456789abcdef0123456789abcdef");
    let packet = |packet_type: &str, body: Value| {
        Packet::new(packet_type, body.as_object().cloned().expect("a map"))
    };
    // It never lets go of the key, so a press that arrives is seen later, too.
    let presses_enter = |peer: &mut PairedPeer, route: u32| {
        let key = json!({ "seq": 2, "moveSeq": 0, "fence": [0, 0], "key": { "code": ENTER, "pressed": true } });
        let events = json!({ "route": route, "events": [key] });
        peer.send_packet(&packet(packet::TYPE_KVM_EVENTS, events));
    };
    peer.enter_and_get_lane_port(1, "left", 0.5);
    hold_key_a(&mut peer, 1);
    let look = |what: &str, number: u64| {
        let body = json!({ "do": what, "number": number, "version": 1 });
        packet(packet::TYPE_SCREEN_LOOK, body)
    };
    peer.send_packet(&look("ask", 1));
    let stage = || {
        let status = daemon.ipc_call("screen", Map::new()).result;
        status.expect("a status")["now"]["stage"].clone()
    };
    wait_until("the question", || stage() == "question");
    assert!(!x11_key_pressed(30), "what was held is let go");
    let port = peer.udp_port();
    for route in 1..30 {
        presses_enter(&mut peer, route);
        assert!(!x11_key_pressed(ENTER), "in visit {route}");
        let enter =
            json!({ "route": route + 1, "edge": "left", "position": 0.5, "lanePort": port });
        peer.send_packet(&packet(packet::TYPE_KVM_ENTER, enter));
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!x11_key_pressed(ENTER));
    assert_eq!(stage(), "question");

    // It closes the question, and may press again.
    peer.send_packet(&look("end", 1));
    wait_until("it is over", || stage().is_null());
    let enter = json!({ "route": 90, "edge": "left", "position": 0.5, "lanePort": port });
    peer.send_packet(&packet(packet::TYPE_KVM_ENTER, enter));
    presses_enter(&mut peer, 90);
    wait_until("the key is pressed", || x11_key_pressed(ENTER));
    let _ = daemon.stop();
}

// Release everything also when the program ends: nobody else will.
#[cfg(target_os = "linux")]
#[test]
fn kvm_x11_stopping_the_daemon_releases_held_keys() {
    if !require_specific("kvm_x11_stop", "x11") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    // Xvfb resets, and forgets held keys, when its last client leaves.
    let _x11 = x11rb::rust_connection::RustConnection::connect(None).expect("x11");
    let mut daemon = start_daemon();
    let mut peer = PairedPeer::connect_and_pair(&daemon, "6123456789abcdef0123456789abcdef");
    peer.enter_and_get_lane_port(1, "left", 0.5);
    hold_key_a(&mut peer, 1);
    assert_eq!(daemon.stop().code(), Some(0));
    wait_until("KEY_A is released by stopping", || !x11_key_pressed(30));
}

/// The wheel is turned far, and faster than the display can follow.
#[cfg(target_os = "linux")]
#[test]
fn kvm_x11_the_wheel_does_not_fill_the_memory() {
    if !require_specific("kvm_x11_much_wheel", "x11") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let daemon = start_daemon();
    let mut peer = PairedPeer::connect_and_pair(&daemon, "6123456789abcdef0123456789abcdef");
    peer.enter_and_get_lane_port(1, "left", 0.5);
    let path = format!("/proc/{}/status", daemon.pid().expect("pid"));
    let memory = |name| {
        let status = std::fs::read_to_string(&path).expect("status");
        let line = status.lines().find_map(|l| l.strip_prefix(name));
        let number = line.and_then(|l| l.split_whitespace().next()?.parse::<u64>().ok());
        number.expect("a number")
    };
    let before = memory("VmRSS:");
    let mut all = Vec::new();
    for i in 1..=5_000 {
        // The mouse goes on a little, too, so that the end can be seen.
        let turn = |n| {
            json!({"seq": 4 * i + n - 4, "moveSeq": i, "fence": [f64::from(i) / 10.0, 0],
                "scroll": {"axis": "vertical", "v120": 1200}})
        };
        let body = json!({"route": 1, "events": [turn(1), turn(2), turn(3), turn(4)]});
        let Value::Object(body) = body else {
            unreachable!()
        };
        all.extend(packet::encode(&Packet::new(packet::TYPE_KVM_EVENTS, body)));
    }
    peer.rt.block_on(async {
        peer.writer.write_all(&all).await.expect("events");
        peer.writer.flush().await.expect("flush");
    });
    // From the middle of the left edge.
    let (_w, h) = x11_screen_size();
    x11_wait_mouse_near((501, h / 2), 5);
    // The most that it ever was: 5 to 15 MB, and 8 to 18 MB with four times as many packets.
    let more = memory("VmHWM:").saturating_sub(before);
    // Each packet takes 7 KB: 35 MB, if all of them wait.
    assert!(more < 20_000, "{more} KB more");
}

#[cfg(target_os = "linux")]
fn open_x11() -> deskweave::kvm::x11::X11Backend {
    let mut rt = tokio::runtime::Builder::new_current_thread();
    let rt = rt.enable_all().build().expect("runtime");
    let open = deskweave::kvm::x11::X11Backend::open();
    let opened = tokio::task::LocalSet::new().block_on(&rt, open);
    opened.expect("backend")
}

/// The library for X11 remembers what was sent until it reads an answer. Without one it kept 16 bytes for each event.
#[cfg(target_os = "linux")]
#[test]
fn kvm_x11_what_was_sent_is_forgotten() {
    use deskweave::kvm::receiver::InjectOp;

    if !require_specific("kvm_x11_what_was_sent_is_forgotten", "x11") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut backend = open_x11();
    // After 65,000 the library asks by itself.
    for i in 0..60_000 {
        let dx = if i % 2 == 0 { 1.0 } else { -1.0 };
        let moved = backend.apply(InjectOp::Move { dx, dy: 0.0 });
        moved.expect("moved");
    }
    let remembered = format!("{backend:?}").matches("SentRequest {").count();
    println!("remembered: {remembered}");
    // The last 1,000 are always there: fewer would mean that the server is asked too often. A busy one may be some
    // thousands behind.
    let is_right = (500..10_000).contains(&remembered);
    assert!(is_right, "{remembered} of 60,000");
}

#[cfg(target_os = "linux")]
#[test]
fn kvm_x11_enter_is_answered_on_the_link_it_came_from() {
    if !require_specific("kvm_x11_two_peers", "x11") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut daemon = start_daemon();
    let mut a = PairedPeer::connect_and_pair(&daemon, "8123456789abcdef0123456789abcdef");
    let mut b = PairedPeer::connect_and_pair(&daemon, "9123456789abcdef0123456789abcdef");
    assert!(a.enter_and_get_lane_port(1, "left", 0.5) > 0);
    assert!(b.enter_and_get_lane_port(1, "left", 0.5) > 0);
    let _ = daemon.stop();
}

#[cfg(target_os = "linux")]
#[test]
fn kvm_x11_silence_releases_a_held_key() {
    if !require_specific("kvm_x11_silence", "x11") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut daemon = start_daemon();
    let mut peer = PairedPeer::connect_and_pair(&daemon, "a123456789abcdef0123456789abcdef");
    peer.enter_and_get_lane_port(1, "left", 0.5);
    hold_key_a(&mut peer, 1);
    let deadline = Instant::now() + Duration::from_secs(8);
    while x11_key_pressed(30) {
        assert!(Instant::now() < deadline, "silence did not release KEY_A");
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = daemon.stop();
}

#[cfg(target_os = "linux")]
fn controlled() -> DaemonOptions {
    DaemonOptions {
        allow: &["be-controlled"],
        ..DaemonOptions::default()
    }
}

#[cfg(target_os = "linux")]
#[test]
fn kvm_x11_a_choice_survives_a_restart() {
    if !require_specific("kvm_x11_restart", "x11") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut daemon = DaemonGuard::start(controlled());
    let peer = PairedPeer::connect_and_pair(&daemon, "4423456789abcdef0123456789abcdef");
    drop(peer);
    let _ = daemon.stop();
    let mut daemon = daemon.again(controlled());
    wait_until("the X11 backend is open", || {
        get_kvm_status(&daemon)["backend"] == "x11"
    });
    let _ = daemon.stop();
}

/// The permission that a library kept up to 0.1 is ours only if control was allowed then. Else it is that
/// of a real Lan Mouse.
#[cfg(all(target_os = "linux", feature = "kvm-portal"))]
#[test]
fn who_allows_control_already_keeps_the_permission_of_before() {
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut daemon = DaemonGuard::start(controlled());
    let token = daemon.data_dir.join("kvm-restore-token");
    get_kvm_status(&daemon);
    // From now on only this file counts.
    wait_until("an empty file", || {
        fs::read(&token).is_ok_and(|saved| saved.is_empty())
    });
    drop(PairedPeer::connect_and_pair(
        &daemon,
        "7423456789abcdef0123456789abcdef",
    ));
    let _ = daemon.stop();
    // As after an update from 0.1.
    fs::remove_file(&token).expect("remove");
    let mut daemon = daemon.again(controlled());
    assert_eq!(get_kvm_status(&daemon)["receive"], true);
    assert!(!token.exists());
    let _ = daemon.stop();
}

/// The switch must reach what types, at once and after a restart, not only the status.
#[cfg(target_os = "linux")]
#[test]
fn kvm_x11_swapped_control_types_super() {
    if !require_specific("kvm_x11_swapped_control", "x11") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let tmp = DaemonGuard::new_temp();
    let [c, d, r] = ["config", "data", "run"].map(|n| tmp.path().join(n));
    let start = || {
        let opts = DaemonOptions {
            allow: &["be-controlled"],
            ..DaemonOptions::default()
        };
        let own = DaemonGuard::new_temp();
        DaemonGuard::start_with_dirs(own, opts, c.clone(), d.clone(), r.clone())
    };
    let types = |peer: &mut PairedPeer, there: u16| {
        let port = peer.enter_and_get_lane_port(1, "left", 0.5);
        let kind = EventKind::Key {
            code: 29, // Control
            pressed: true,
        };
        let event = InputEvent {
            seq: 1,
            fence_move: 0,
            fence_dx: 0.0,
            fence_dy: 0.0,
            kind,
        };
        let events = vec![event];
        peer.send_lane(port, &LaneBody::Events { route: 1, events });
        wait_until(&format!("key {there} is held"), || x11_key_pressed(there));
        let leave = json!({ "route": 1 }).as_object().cloned();
        peer.send_packet(&Packet::new(packet::TYPE_KVM_LEAVE, leave.expect("object")));
        wait_until(&format!("key {there} is let go"), || {
            !x11_key_pressed(there)
        });
    };
    let mut daemon = start();
    let mut peer = PairedPeer::connect_and_pair(&daemon, "6123456789abcdef0123456789abcdef");
    types(&mut peer, 29);
    let args = json!({ "id": "6123456789abcdef0123456789abcdef", "features": ["swap-control"] });
    let on = daemon.ipc_call("allow", args.as_object().cloned().expect("object"));
    let on = on.result.expect("allowed");
    assert_eq!(on["notThere"], json!([]), "there is nothing to allow there");
    peer.connect_again(&daemon);
    types(&mut peer, 125);
    let _ = daemon.stop();
    let mut daemon = start();
    // The same device: to pair a new one would apply the settings once more.
    peer.connect_again(&daemon);
    types(&mut peer, 125);
    let _ = daemon.stop();
}

// A TLS 1.2 link gets no lane: its exporter does not reliably bind to the session. TLS still works.
#[cfg(target_os = "linux")]
#[test]
fn kvm_x11_tls12_link_has_no_lane_but_still_drives() {
    if !require_specific("kvm_x11_tls12_link_has_no_lane", "x11") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut daemon = start_daemon();
    let id = "5123456789abcdef0123456789abcdef";
    let mut peer = PairedPeer::connect_with(&daemon, id, &rustls::version::TLS12);
    let status = get_kvm_status(&daemon);
    let mut watcher = Watcher::start(&daemon, json!({})).expect("watch");
    watcher.lines();
    assert_eq!(peer.enter_and_get_lane_port(1, "left", 0.5), 0);
    watcher.hears_only(&["kvm"]);

    let port = u16::try_from(status["lanePort"].as_u64().expect("lanePort")).expect("u16");
    assert!(peer.gets_no_pong(port), "no lane, no PONG");

    let (_w, h) = x11_screen_size();
    let y = ((h - 1) as f64 * 0.5).round() as i32;
    let Value::Object(mv) = json!({"route": 1, "moveSeq": 1, "dx": 30.0, "dy": 0.0}) else {
        unreachable!()
    };
    peer.send_packet(&Packet::new(packet::TYPE_KVM_MOVE, mv));
    x11_wait_mouse_near((31, y), 1);
    let _ = daemon.stop();
}

#[cfg(target_os = "linux")]
#[test]
fn kvm_lane_security_and_tls_fallback() {
    if !require_specific("kvm_lane_security_and_tls_fallback", "x11") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut daemon = start_daemon();

    let (_w, h) = x11_screen_size();
    let expected_y = ((h - 1) as f64 * 0.5).round() as i32;

    let mut peer = PairedPeer::connect_and_pair(&daemon, "2123456789abcdef0123456789abcdef");
    let lane_port = peer.enter_and_get_lane_port(3, "left", 0.5);
    x11_wait_mouse_near((1, expected_y), 1);

    // 1. Wrong key injects nothing.
    let bad_key = LaneKey::new(&[0xaa; 32]);
    let bad_dg = bad_key
        .seal_body(
            1,
            &LaneBody::Move {
                route: 3,
                move_seq: 1,
                event_seq: 0,
                dx: 100.0,
                dy: 0.0,
            },
        )
        .expect("seal bad");
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), lane_port);
    peer.udp.send_to(&bad_dg, target).expect("send bad key");

    // 2. Valid key from a non-paired IP (127.0.0.2) injects nothing.
    let other_ip_sock = UdpSocket::bind("127.0.0.2:0").expect("bind 127.0.0.2");
    let spoof_dg = peer
        .tx_key
        .seal_body(
            1,
            &LaneBody::Move {
                route: 3,
                move_seq: 1,
                event_seq: 0,
                dx: 150.0,
                dy: 0.0,
            },
        )
        .expect("seal spoof");
    other_ip_sock
        .send_to(&spoof_dg, target)
        .expect("send from wrong ip");

    // The PONG shows that the daemon is past both datagrams.
    assert_eq!(peer.ping(lane_port), 1);
    assert_eq!(x11_mouse_location(), (1, expected_y));

    // 3. A valid move is accepted, a replayed PING is not answered.
    peer.send_lane(
        lane_port,
        &LaneBody::Move {
            route: 3,
            move_seq: 1,
            event_seq: 0,
            dx: 20.0,
            dy: 0.0,
        },
    );
    x11_wait_mouse_near((21, expected_y), 1);
    let ping = peer.send_lane(lane_port, &LaneBody::Ping { t_us: 424242 });
    peer.udp.send_to(&ping, target).expect("send replay");
    peer.udp.recv_from(&mut [0u8; 128]).expect("PONG 2");
    assert_eq!(peer.ping(lane_port), 3, "the replay was answered too");

    // 4. TLS fallback: move and events over TLS still arrive.
    let mut mv = Map::new();
    mv.insert("route".to_owned(), json!(3));
    mv.insert("moveSeq".to_owned(), json!(2));
    mv.insert("dx".to_owned(), json!(51.0));
    mv.insert("dy".to_owned(), json!(10.0));
    peer.send_packet(&Packet::new(packet::TYPE_KVM_MOVE, mv));
    x11_wait_mouse_near((52, expected_y + 10), 1);

    let mut evs = Map::new();
    evs.insert("route".to_owned(), json!(3));
    evs.insert(
        "events".to_owned(),
        json!([
            {"seq": 1, "moveSeq": 2, "fence": [51.0, 10.0], "key": {"code": 30, "pressed": true}},
        ]),
    );
    peer.send_packet(&Packet::new(packet::TYPE_KVM_EVENTS, evs));
    wait_until("KEY_A held via TLS fallback", || x11_key_pressed(30));

    let mut leave = Map::new();
    leave.insert("route".to_owned(), json!(3));
    peer.send_packet(&Packet::new(packet::TYPE_KVM_LEAVE, leave));
    wait_until("KEY_A released on leave", || !x11_key_pressed(30));

    let _ = daemon.stop();
}

/// The desktop could end it because somebody stopped it by hand. Only who allows it again wants it back.
#[cfg(target_os = "linux")]
#[test]
fn only_allowing_it_again_tries_the_desktop_again() {
    let tmp = DaemonGuard::new_temp();
    let path = tmp.path().join("desktop");
    let desktop = std::os::unix::net::UnixListener::bind(&path).expect("bind");
    let count = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&count);
    // It hangs up at once.
    std::thread::spawn(move || {
        while desktop.accept().is_ok() {
            counted.fetch_add(1, Ordering::SeqCst);
        }
    });
    let calls = || count.swap(0, Ordering::SeqCst);
    let daemon = DaemonGuard::start(DaemonOptions {
        wayland_display: Some(path.to_string_lossy().into_owned()),
        ..DaemonOptions::default()
    });
    let id = "4123456789abcdef0123456789abcdef";
    let _peer = PairedPeer::connect_and_pair(&daemon, id);
    let allow = || {
        daemon.choose("allow", id, &["be-controlled"]);
        wait_until("it tried", || calls() > 0);
        wait_until("it gave up", || {
            let status = get_kvm_status(&daemon);
            status["receive"] == true && status["why"] != "portal_asks"
        });
    };
    allow();
    calls();
    let place = json!({"place": {"device": id, "edge": "left"}});
    let place = daemon.ipc_call("kvm", place.as_object().expect("an object").clone());
    assert!(place.ok, "{:?}", place.error);
    assert_eq!(get_kvm_status(&daemon)["backend"], "none");
    assert_eq!(calls(), 0, "another setting opened it");
    allow();
}

/// Our own way to the edge says other words than the one of sway when nothing is there. Both are "not possible", and not a no.
#[cfg(all(target_os = "linux", feature = "kvm-portal"))]
#[test]
fn gnome_goes_our_own_way_to_the_edge_and_each_way_says_why_not() {
    let [gnome, kde, sway] = ["ubuntu:GNOME", "KDE", "sway"].map(|desktop| {
        let daemon = DaemonGuard::start(DaemonOptions {
            wayland_display: Some("/nonexistent/wayland-0".to_owned()),
            env: vec![("XDG_CURRENT_DESKTOP", desktop.to_owned())],
            ..DaemonOptions::default()
        });
        let id = "5123456789abcdef0123456789abcdef";
        let mut peer = PairedPeer::connect_and_pair(&daemon, id);
        daemon.choose("allow", id, &["control"]);
        let place = json!({"place": {"device": id, "edge": "left"}});
        let place = daemon.ipc_call("kvm", place.as_object().expect("an object").clone());
        assert!(place.ok, "{:?}", place.error);
        // GNOME and KDE are not asked before it is here.
        peer.connect_again(&daemon);
        wait_until("it says why", || {
            get_kvm_status(&daemon)["captureWhy"] == "not_possible"
        });
        get_kvm_status(&daemon)["captureReason"].clone()
    });
    assert_eq!(gnome, kde);
    assert_ne!(gnome, sway);
}

/// GNOME and KDE need the portal. Without it the answer is a clear reason, not Xwayland.
#[cfg(all(target_os = "linux", not(feature = "kvm-portal")))]
#[test]
fn without_portal_support_a_wayland_session_says_so() {
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let daemon = DaemonGuard::start(DaemonOptions {
        wayland_display: Some("/nonexistent/wayland-0".to_owned()),
        ..DaemonOptions::default()
    });
    let peer = PairedPeer::connect_and_pair(&daemon, "3223456789abcdef0123456789abcdef");
    daemon.choose("allow", &peer.id, &["be-controlled"]);
    let status = get_kvm_status(&daemon);
    assert_eq!(status["backend"], "none", "{status}");
    let reason = status["reason"].as_str().unwrap_or("");
    assert!(reason.contains("built without portal support"), "{status}");
    assert_eq!(status["why"], "not_possible");
}

// The spike of plan 04b: capture relies on XFixes barriers with XI 2.3 events, and the way back on
// our own injected motion hitting one.
#[cfg(target_os = "linux")]
#[test]
fn kvm_x11_a_barrier_reports_injected_motion_and_can_be_released() {
    use deskweave::kvm::receiver::InjectOp;
    use x11rb::connection::{Connection as _, RequestConnection as _};
    use x11rb::protocol::Event;
    use x11rb::protocol::xfixes::{self, BarrierDirections, ConnectionExt as _};
    use x11rb::protocol::xinput::{
        self, BarrierHitEvent, BarrierReleasePointerInfo, ConnectionExt as _, EventMask,
        XIEventMask,
    };
    use x11rb::protocol::xproto::ConnectionExt as _;
    use x11rb::wrapper::ConnectionExt as _;

    if !require_specific("kvm_x11_a_barrier_reports_injected_motion", "x11") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let (conn, screen_num) = x11rb::rust_connection::RustConnection::connect(None).expect("x11");
    let root = conn.setup().roots[screen_num].root;
    let (w, h) = x11_screen_size();
    assert!(
        conn.extension_information(xfixes::X11_EXTENSION_NAME)
            .expect("query")
            .is_some()
    );
    conn.xfixes_query_version(5, 0)
        .expect("xfixes")
        .reply()
        .expect("xfixes 5");
    let xi = conn
        .xinput_xi_query_version(2, 3)
        .expect("xinput")
        .reply()
        .expect("xinput 2.3");
    assert_eq!((xi.major_version, xi.minor_version), (2, 3));
    let mask = EventMask {
        deviceid: xinput::Device::ALL_MASTER.into(),
        mask: vec![XIEventMask::BARRIER_HIT | XIEventMask::BARRIER_LEAVE],
    };
    conn.xinput_xi_select_events(root, &[mask]).expect("select");

    let barrier = |x: i32| {
        let id = conn.generate_id().expect("id");
        let (x, h) = (x as u16, h as u16);
        // It lets only motion to the left pass.
        let pass = BarrierDirections::NEGATIVE_X;
        conn.xfixes_create_pointer_barrier(id, root, x, 0, x, h, pass, &[])
            .expect("create")
            .check()
            .expect("barrier");
        id
    };
    let place = |x: i32| {
        conn.warp_pointer(x11rb::NONE, root, 0, 0, 0, 0, x as i16, (h / 2) as i16)
            .expect("warp");
        conn.sync().expect("sync");
    };
    let next_hit = || -> Option<BarrierHitEvent> {
        let deadline = Instant::now() + Duration::from_millis(300);
        while Instant::now() < deadline {
            if let Some(Event::XinputBarrierHit(hit)) = conn.poll_for_event().expect("poll") {
                return Some(hit);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        None
    };
    let mut inject = open_x11();
    let mut push = |dx: f64| {
        inject
            .apply(InjectOp::Move { dx, dy: 0.0 })
            .expect("inject")
    };
    let dx = |hit: &BarrierHitEvent| hit.dx.integral;

    // The edge of the desktop: the server stops the pointer there anyway, but still reports.
    let edge = barrier(w);
    place(w - 1);
    for _ in 0..2 {
        push(30.0);
        let hit = next_hit().expect("a hit at the edge");
        assert_eq!((hit.barrier, dx(&hit)), (edge, 30));
    }

    // Letting go is seen only where the pointer could move on.
    let middle = barrier(w / 2);
    place(w / 2 - 1);
    push(30.0);
    let hit = next_hit().expect("a hit in the middle");
    assert_eq!((hit.barrier, dx(&hit)), (middle, 30));
    assert_eq!(x11_mouse_location().0, w / 2 - 1, "held");
    conn.xinput_xi_barrier_release_pointer(&[BarrierReleasePointerInfo {
        deviceid: hit.deviceid,
        barrier: middle,
        eventid: hit.eventid,
    }])
    .expect("release");
    conn.sync().expect("sync");
    push(30.0);
    assert!(next_hit().is_none(), "released");
    assert_eq!(x11_mouse_location().0, w / 2 + 29);
}

/// 60 motions of `step`, in 1.2 s or more. `before`: as many went before, and got here.
#[cfg(target_os = "macos")]
fn sweep(peer: &mut PairedPeer, route: u32, before: Option<i32>, step: (i32, i32)) {
    let (seq, at) = before.map_or((0, 0), |at| (60, at));
    for i in 1..=60 {
        let (dx, dy) = (at + step.0 * i, step.1 * i);
        let body = json!({"route": route, "moveSeq": seq + i, "dx": dx, "dy": dy});
        let Value::Object(body) = body else {
            unreachable!()
        };
        peer.send_packet(&Packet::new(packet::TYPE_KVM_MOVE, body));
        std::thread::sleep(Duration::from_millis(20));
    }
}

// Moves the real pointer, so it runs only when asked: in CI.
#[cfg(target_os = "macos")]
#[test]
fn kvm_macos_a_push_at_the_edge_gives_the_pointer_back() {
    if !require_specific("kvm_macos_push_back", "macos") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut daemon = start_daemon();
    let mut peer = PairedPeer::connect_and_pair(&daemon, "5123456789abcdef0123456789abcdef");
    let status = get_kvm_status(&daemon);
    assert_eq!(status["backend"], "macos", "no permission? {status}");

    // Across the screen, and near the edge it came in at, but not at it: it stays.
    peer.enter_and_get_lane_port(1, "left", 0.5);
    sweep(&mut peer, 1, None, (100, 100));
    assert_eq!(get_kvm_status(&daemon)["sessions"][0]["route"], 1);
    peer.enter_and_get_lane_port(2, "left", 0.5);
    sweep(&mut peer, 2, None, (10, 0));
    sweep(&mut peer, 2, Some(600), (-8, 0));
    assert_eq!(get_kvm_status(&daemon)["sessions"][0]["route"], 2);
    // Back out where it came in. That it is there at all shows that entering placed the pointer.
    for (route, edge, at, step) in [
        (3, "left", 0.25, (-100, 0)),
        (4, "right", 0.75, (100, 0)),
        (5, "bottom", 0.4, (0, 100)),
    ] {
        peer.enter_and_get_lane_port(route, edge, at);
        sweep(&mut peer, route, None, step);
        let back = peer.read_packet();
        assert_eq!(back.packet_type, packet::TYPE_KVM_RETURN);
        assert_eq!(back.body["route"], route);
        let position = back.body["position"].as_f64().unwrap();
        assert!((position - at).abs() < 0.01, "{edge}: {position}");
    }
    let _ = daemon.stop();
}

/// What a program on this Mac sees of an event that we posted.
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq)]
struct Seen {
    kind: u32,
    key: i64,
    flags: u64,
    repeat: bool,
    clicks: i64,
    lines: i64,
    pixels: i64,
    button: i64,
    delta: (i64, i64),
    at: (f64, f64),
    when: Instant,
}

/// Listens to our own events, and to nothing else, while `act` runs and until `count` have come.
#[cfg(target_os = "macos")]
fn posted_while(count: usize, act: impl FnOnce()) -> Vec<Seen> {
    use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};
    use core_graphics::event::{
        CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType as T,
        CallbackResult, EventField as F,
    };
    use std::sync::mpsc;

    let seen = Arc::new(Mutex::new(Vec::new()));
    let (ready, is_ready) = mpsc::channel();
    let (stop, stopped) = mpsc::channel::<()>();
    let into = Arc::clone(&seen);
    let listener = std::thread::spawn(move || {
        let kinds = vec![
            T::LeftMouseDown,
            T::LeftMouseUp,
            T::RightMouseDown,
            T::RightMouseUp,
            T::MouseMoved,
            T::RightMouseDragged,
            T::KeyDown,
            T::KeyUp,
            T::FlagsChanged,
            T::ScrollWheel,
        ];
        CGEventTap::with_enabled(
            CGEventTapLocation::Session,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::ListenOnly,
            kinds,
            |_, kind, event| {
                let field = |f| event.get_integer_value_field(f);
                if field(F::EVENT_SOURCE_USER_DATA) == deskweave::kvm::macos::MARK {
                    into.lock().unwrap().push(Seen {
                        kind: kind as u32,
                        key: field(F::KEYBOARD_EVENT_KEYCODE),
                        flags: event.get_flags().bits(),
                        repeat: field(F::KEYBOARD_EVENT_AUTOREPEAT) != 0,
                        clicks: field(F::MOUSE_EVENT_CLICK_STATE),
                        lines: field(F::SCROLL_WHEEL_EVENT_DELTA_AXIS_1),
                        pixels: field(F::SCROLL_WHEEL_EVENT_POINT_DELTA_AXIS_1),
                        button: field(F::MOUSE_EVENT_BUTTON_NUMBER),
                        delta: (field(F::MOUSE_EVENT_DELTA_X), field(F::MOUSE_EVENT_DELTA_Y)),
                        at: (event.location().x, event.location().y),
                        when: Instant::now(),
                    });
                }
                CallbackResult::Keep
            },
            || {
                ready.send(()).unwrap();
                while stopped.try_recv() == Err(mpsc::TryRecvError::Empty) {
                    // SAFETY: a constant of the framework.
                    let mode = unsafe { kCFRunLoopDefaultMode };
                    CFRunLoop::run_in_mode(mode, Duration::from_millis(50), false);
                }
            },
        )
        .expect("this test needs the Accessibility permission");
    });
    is_ready.recv().unwrap();
    act();
    let deadline = Instant::now() + Duration::from_secs(5);
    while seen.lock().unwrap().len() < count && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    // One too many would come now.
    std::thread::sleep(Duration::from_millis(200));
    stop.send(()).unwrap();
    listener.join().unwrap();
    let seen = seen.lock().unwrap();
    seen.clone()
}

#[cfg(target_os = "macos")]
#[test]
fn kvm_macos_programs_see_input_like_that_of_a_mac() {
    if !require_specific("kvm_macos_programs_see", "macos") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let was_quick = (0..3).any(|_| programs_see_input_like_that_of_a_mac());
    assert!(was_quick, "this Mac stood still each time");
}

/// `false`: this Mac stood still between two clicks, so they are no double click, and that says nothing about Weave.
#[cfg(target_os = "macos")]
fn programs_see_input_like_that_of_a_mac() -> bool {
    let mut daemon = start_daemon();
    let mut peer = PairedPeer::connect_and_pair(&daemon, "6123456789abcdef0123456789abcdef");
    let port = peer.enter_and_get_lane_port(1, "left", 0.5);

    let key = |code, pressed| EventKind::Key { code, pressed };
    let button = |pressed| EventKind::Button { code: 272, pressed };
    let axis = ScrollAxis::Vertical;
    let kinds = [
        key(42, true),   // left Shift
        key(103, true),  // Up
        key(103, true),  // held
        key(103, false), //
        key(42, false),
        button(true),
        button(false),
        button(true),
        button(false),
        EventKind::Scroll { axis, v120: 120 },
        EventKind::ScrollSmooth { axis, value: -25.0 },
    ];
    // How far the pointer went before each of them. A lost motion comes with the event after it.
    let right = |pressed| EventKind::Button { code: 273, pressed };
    let kinds = kinds.map(|kind| ((0, 0.0, 0.0), kind));
    let dragged = [
        ((1, 10.0, 5.0), right(true)),
        ((2, 30.0, 4.0), right(false)),
    ];
    let events = (1..).zip(kinds.into_iter().chain(dragged));
    let events = events.map(|(seq, (fence, kind))| InputEvent {
        seq,
        fence_move: fence.0,
        fence_dx: fence.1,
        fence_dy: fence.2,
        kind,
    });
    let events: Vec<_> = events.collect();
    // The two motions count, too.
    let count = events.len() + 2;
    let mut start = Instant::now();
    let seen = posted_while(count, || {
        start = Instant::now();
        for events in events.chunks(lane::MAX_EVENTS_PER_PACKET) {
            let events = events.to_vec();
            peer.send_lane(port, &LaneBody::Events { route: 1, events });
        }
    });
    assert_eq!(seen.len(), count, "{seen:#?}");

    const SHIFT: u64 = 0x2_0002;
    const ARROW: u64 = 0xA0_0000;
    let keys = seen[..5].iter();
    let keys: Vec<_> = keys
        .map(|s| (s.kind, s.key, s.flags & (SHIFT | ARROW), s.repeat))
        .collect();
    assert_eq!(
        keys,
        [
            (12, 0x38, SHIFT, false),
            (10, 0x7E, SHIFT | ARROW, false),
            (10, 0x7E, SHIFT | ARROW, true),
            (11, 0x7E, SHIFT | ARROW, false),
            (12, 0x38, 0, false),
        ]
    );
    let clicks: Vec<_> = seen[5..9].iter().map(|s| (s.kind, s.clicks)).collect();
    let double = [(1, 1), (2, 1), (1, 2), (2, 2)];
    // Weave looks at its clock at each press, and both times are between these two.
    let most = seen[7].when - start;
    let places = [seen[5].at, seen[7].at];
    if clicks != double && most >= Duration::from_millis(500) {
        println!("no double click: at most {most:?} between them, at {places:?}");
        return false;
    }
    assert_eq!(
        clicks, double,
        "at most {most:?} between them, at {places:?}"
    );
    assert_eq!((seen[9].kind, seen[9].lines), (22, -3), "three lines down");
    assert_eq!((seen[10].kind, seen[10].pixels), (22, 25), "up");
    // Moved, pressed, dragged, released: the right button.
    let mouse: Vec<_> = seen[11..]
        .iter()
        .map(|s| (s.kind, s.button, s.delta))
        .collect();
    assert_eq!(
        mouse,
        [
            (5, 0, (10, 5)),
            (3, 1, (0, 0)),
            (7, 1, (20, -1)),
            (4, 1, (0, 0)),
        ]
    );
    let way = |from: usize, to: usize| {
        let (from, to) = (seen[from].at, seen[to].at);
        ((to.0 - from.0).round(), (to.1 - from.1).round())
    };
    assert_eq!(
        [way(11, 12), way(11, 13), way(13, 14)],
        [(0.0, 0.0), (20.0, -1.0), (0.0, 0.0)]
    );

    // Somebody here has moved the pointer since: the next click is there.
    std::thread::sleep(Duration::from_millis(150));
    let there = core_graphics::geometry::CGPoint::new(222.0, 111.0);
    core_graphics::display::CGDisplay::warp_mouse_cursor_position(there).expect("warp");
    std::thread::sleep(Duration::from_millis(50));
    let click = InputEvent {
        seq: 14,
        fence_move: 2,
        fence_dx: 30.0,
        fence_dy: 4.0,
        kind: button(true),
    };
    let release = InputEvent {
        seq: 15,
        kind: button(false),
        ..click
    };
    let seen = posted_while(2, || {
        let events = vec![click, release];
        peer.send_lane(port, &LaneBody::Events { route: 1, events });
    });
    let places: Vec<_> = seen.iter().map(|s| (s.kind, s.at)).collect();
    assert_eq!(places, [(1, (222.0, 111.0)), (2, (222.0, 111.0))]);
    let _ = daemon.stop();
    true
}

/// Input like that of a real mouse and keyboard: without our mark.
#[cfg(target_os = "macos")]
struct Hands(core_graphics::event_source::CGEventSource);

#[cfg(target_os = "macos")]
impl Hands {
    fn new() -> Self {
        use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
        Self(CGEventSource::new(CGEventSourceStateID::HIDSystemState).expect("event source"))
    }

    fn mouse(&self, kind: core_graphics::event::CGEventType, at: (f64, f64), (dx, dy): (i64, i64)) {
        use core_graphics::event::{CGEvent, CGEventTapLocation, CGMouseButton, EventField};
        let at = core_graphics::geometry::CGPoint::new(at.0, at.1);
        let event = CGEvent::new_mouse_event(self.0.clone(), kind, at, CGMouseButton::Left);
        let event = event.expect("mouse event");
        event.set_integer_value_field(EventField::MOUSE_EVENT_DELTA_X, dx);
        event.set_integer_value_field(EventField::MOUSE_EVENT_DELTA_Y, dy);
        event.post(CGEventTapLocation::HID);
        std::thread::sleep(Duration::from_millis(20));
    }

    fn moved(&self, at: (f64, f64), delta: (i64, i64)) {
        self.mouse(core_graphics::event::CGEventType::MouseMoved, at, delta);
    }

    fn key(&self, key: u16, pressed: bool) {
        use core_graphics::event::{CGEvent, CGEventTapLocation};
        let event = CGEvent::new_keyboard_event(self.0.clone(), key, pressed);
        event.expect("key event").post(CGEventTapLocation::HID);
        std::thread::sleep(Duration::from_millis(20));
    }

    /// Up is positive, as macOS counts.
    fn scroll(&self, unit: u32, up: i32) {
        use core_graphics::event::{CGEvent, CGEventTapLocation};
        let event = CGEvent::new_scroll_event(self.0.clone(), unit, 1, up, 0, 0);
        event.expect("scroll event").post(CGEventTapLocation::HID);
        std::thread::sleep(Duration::from_millis(20));
    }

    fn pointer(&self) -> (f64, f64) {
        let event = core_graphics::event::CGEvent::new(self.0.clone()).expect("event");
        (event.location().x, event.location().y)
    }

    /// Whether the programs here think that this key is down.
    fn is_down(key: u16) -> bool {
        #[link(name = "ApplicationServices", kind = "framework")]
        unsafe extern "C" {
            fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
        }
        // SAFETY: takes numbers and only answers.
        unsafe { CGEventSourceKeyState(0, key) }
    }

    /// Pushes over the right edge, a quarter down, until the peer is asked to take the input.
    fn cross(&self, peer: &mut PairedPeer, (width, height): (f64, f64)) -> u64 {
        let at = (width - 1.0, height / 4.0);
        self.moved((width - 40.0, at.1), (-1, 0));
        // The peer has one second to answer. So it listens while we push, and answers at once, however slow the machine is.
        let is_asked = std::sync::atomic::AtomicBool::new(false);
        let enter = std::thread::scope(|scope| {
            scope.spawn(|| {
                // The events of one source stay in one thread.
                let hands = Self::new();
                // Long enough to cross.
                for _ in 0..12 {
                    if is_asked.load(Ordering::Relaxed) {
                        break;
                    }
                    hands.moved(at, (30, 0));
                }
            });
            // The pushes begin only now, and a slow machine needs a while for them.
            let enter = peer.next_kvm_within(Duration::from_secs(10));
            is_asked.store(true, Ordering::Relaxed);
            // No lane, so everything comes over TLS.
            peer.say(
                packet::TYPE_KVM_LANE,
                json!({ "route": enter.body["route"] }),
            );
            enter
        });
        assert_eq!(enter.packet_type, packet::TYPE_KVM_ENTER, "{enter:?}");
        assert_eq!(enter.body["edge"], "left");
        let position = enter.body["position"].as_f64().expect("position");
        assert!((position - 0.25).abs() < 0.01, "{position}");
        enter.body["route"].as_u64().expect("route")
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl PairedPeer {
    fn say(&mut self, packet_type: &str, body: Value) {
        let Value::Object(body) = body else {
            unreachable!()
        };
        self.send_packet(&Packet::new(packet_type, body));
    }

    /// The next packet about control. Answers what only asks whether we are there.
    fn next_kvm(&mut self) -> Packet {
        self.next_kvm_within(Duration::from_secs(2))
    }

    fn next_kvm_within(&mut self, limit: Duration) -> Packet {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            assert!(Instant::now() < end, "only questions whether it is there");
            let packet = self.read_packet_within(limit);
            if packet.packet_type == packet::TYPE_KVM_PING {
                let route = packet.body["route"].clone();
                self.say(packet::TYPE_KVM_PONG, json!({ "route": route }));
            } else if packet.packet_type.starts_with("deskweave.kvm.") {
                return packet;
            }
        }
    }

    /// The next `count` events, and how far the pointer has gone by then.
    fn events(&mut self, count: usize) -> (Vec<Value>, (f64, f64)) {
        let (mut events, mut way) = (Vec::new(), (0.0, 0.0));
        // A key that is never let go repeats for ever.
        let end = Instant::now() + Duration::from_secs(10);
        while events.len() < count {
            assert!(Instant::now() < end, "{events:?}");
            let packet = self.next_kvm();
            match packet.packet_type.as_str() {
                packet::TYPE_KVM_MOVE => {
                    let sum = |name: &str| packet.body[name].as_f64().expect("a number");
                    way = (sum("dx"), sum("dy"));
                }
                packet::TYPE_KVM_EVENTS => {
                    let new = packet.body["events"].as_array().expect("events");
                    for event in new {
                        let mut event = event.as_object().expect("event").clone();
                        for extra in ["seq", "moveSeq", "fence"] {
                            event.remove(extra);
                        }
                        let event = Value::Object(event);
                        // A busy computer may hold a key for so long that it repeats. A button never does.
                        let is_repeat =
                            event["key"]["pressed"] == true && events.last() == Some(&event);
                        if !is_repeat {
                            events.push(event);
                        }
                    }
                }
                other => panic!("{other}"),
            }
        }
        (events, way)
    }
}

/// Opens the menu of our icon with a click.
#[cfg(all(target_os = "macos", feature = "icon"))]
fn open_menu(daemon: &DaemonGuard, hands: &Hands) {
    use common::mac_bar::ask;
    use core_foundation::base::TCFType;
    use core_foundation::number::CFNumber;
    use core_foundation::string::CFString;
    use core_graphics::event::CGEventType as T;
    use core_graphics::window as w;
    /// `kCGPopUpMenuWindowLevel` of macOS.
    const LAYER_OF_MENUS: i64 = 101;

    wait_until("the icon is seen", || {
        let settings = daemon.ipc_call("settings", Map::new()).result;
        settings.expect("settings")["iconShown"] == true
    });
    let place = ask("get {position, size}").expect("the icon");
    let place: Vec<f64> = place.split(", ").flat_map(str::parse).collect();
    let at = (place[0] + place[2] / 2.0, place[1] + place[3] / 2.0);
    let menus = || {
        let on_screen = w::kCGWindowListOptionOnScreenOnly;
        let all = w::create_window_list(on_screen, w::kCGNullWindowID).expect("a list");
        let all = w::create_description_from_array(all).expect("a list");
        // SAFETY: a constant of the system.
        let layer = unsafe { CFString::wrap_under_get_rule(w::kCGWindowLayer) };
        let layers = all.iter().filter_map(|about| {
            let layer = about.find(&layer)?.downcast::<CFNumber>();
            layer?.to_i64()
        });
        layers.filter(|&layer| layer == LAYER_OF_MENUS).count()
    };
    assert_eq!(menus(), 0);
    hands.moved(at, (1, 1));
    hands.mouse(T::LeftMouseDown, at, (0, 0));
    hands.mouse(T::LeftMouseUp, at, (0, 0));
    wait_until("the menu is open", || menus() == 1);
}

/// As VoiceOver does it: with the mouse nobody can, because that is on the other computer.
#[cfg(all(target_os = "macos", feature = "icon"))]
fn come_home_by_the_menu(peer: &mut PairedPeer) {
    let mut press = common::mac_bar::tell("click menu item \"Bring the pointer back\" of menu 1");
    // Meanwhile the other computer has to say that it is there.
    let press = press.spawn().expect("osascript");
    let mut next = peer.next_kvm();
    while next.packet_type == packet::TYPE_KVM_MOVE {
        next = peer.next_kvm(); // the rest of the push
    }
    assert_eq!(next.packet_type, packet::TYPE_KVM_LEAVE);
    let press = press.wait_with_output().expect("osascript");
    assert!(press.status.success());
}

// Takes the real mouse and keyboard, so it runs only when asked: in CI.
#[cfg(target_os = "macos")]
#[test]
fn kvm_macos_drives_the_computer_at_its_edge() {
    drives_the_computer_at_its_edge(false);
}

/// Neither the icon nor its open menu takes the pointer or the keys.
#[cfg(all(target_os = "macos", feature = "icon"))]
#[test]
fn kvm_macos_drives_beside_the_open_menu_of_the_icon() {
    drives_the_computer_at_its_edge(true);
}

/// Another computer at the right edge of this one, which watches it.
#[cfg(target_os = "macos")]
fn beside_a_mac(daemon: &DaemonGuard) -> PairedPeer {
    let id = "6123456789abcdef0123456789abcdef";
    let peer = PairedPeer::connect_and_pair(daemon, id);
    let place = json!({ "place": { "device": id, "edge": "right" } });
    let resp = daemon.ipc_call("kvm", place.as_object().expect("object").clone());
    assert!(resp.ok, "{:?}", resp.error);
    wait_until("the edge is watched", || {
        let status = get_kvm_status(daemon);
        status["capture"] == "macos" && status["state"] == "home"
    });
    peer
}

#[cfg(target_os = "macos")]
fn drives_the_computer_at_its_edge(with_icon: bool) {
    use core_graphics::event::CGEventType as T;

    if !require_specific("kvm_macos_drives", "macos") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let daemon = DaemonGuard::start(DaemonOptions {
        allow: &["be-controlled", "control"],
        icon: with_icon,
        #[cfg(feature = "icon")]
        env: common::mac_bar::shown_there(),
        ..DaemonOptions::default()
    });
    let mut peer = beside_a_mac(&daemon);

    // The runner has one display.
    let bounds = core_graphics::display::CGDisplay::main().bounds();
    let screen = (bounds.size.width, bounds.size.height);
    let middle = ((screen.0 / 2.0).floor(), (screen.1 / 2.0).floor());
    let is_near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 2.0 && (a.1 - b.1).abs() < 2.0;
    let hands = Hands::new();

    #[cfg(feature = "icon")]
    if with_icon {
        open_menu(&daemon, &hands);
    }
    let route = hands.cross(&mut peer, screen);
    let status = get_kvm_status(&daemon);
    assert_eq!(status["state"], "driving", "{status}");
    // Each event made by a program says where the pointer is, unlike those of a mouse. The daemon
    // looks every 100 ms and puts it back.
    wait_until("the pointer is held in the middle", || {
        hands.moved((500.0, 400.0), (1, 0));
        std::thread::sleep(Duration::from_millis(120));
        is_near(hands.pointer(), middle)
    });

    // The rest of the push counts, so only the difference is known.
    hands.key(0x00, true);
    assert!(!Hands::is_down(0x00), "a program here got the key");
    hands.key(0x00, false);
    let (events, before) = peer.events(2);
    let key = |pressed: bool| json!({ "key": { "code": 30, "pressed": pressed } });
    assert_eq!(events, [key(true), key(false)]);
    for _ in 0..10 {
        hands.moved(middle, (7, -3));
    }
    hands.mouse(T::LeftMouseDown, middle, (0, 0));
    hands.mouse(T::LeftMouseDragged, middle, (5, 0));
    hands.mouse(T::LeftMouseUp, middle, (0, 0));
    hands.scroll(1, -2);
    hands.scroll(0, 10);
    let (events, after) = peer.events(4);
    let button = |pressed: bool| json!({ "button": { "code": 272, "pressed": pressed } });
    let wheel = json!({ "scroll": { "axis": "vertical", "v120": 240 } });
    let smooth = json!({ "scrollSmooth": { "axis": "vertical", "value": -10.0 } });
    assert_eq!(events, [button(true), button(false), wheel, smooth]);
    assert_eq!((after.0 - before.0, after.1 - before.1), (75.0, -30.0));
    assert!(is_near(hands.pointer(), middle), "{:?}", hands.pointer());

    // Home again, where the other computer says.
    let back = json!({ "route": route, "position": 0.75 });
    peer.say(packet::TYPE_KVM_RETURN, back);
    wait_until("the pointer is home", || {
        get_kvm_status(&daemon)["state"] == "home"
    });
    assert_eq!(peer.next_kvm().packet_type, packet::TYPE_KVM_LEAVE);
    let (x, y) = hands.pointer();
    let is_home = x > screen.0 - 80.0 && x < screen.0 && (y - screen.1 * 0.75).abs() < 3.0;
    assert!(is_home, "{x} {y} of {screen:?}");
    hands.key(0x00, true);
    // A busy Mac needs longer than `hands` waits.
    let is_down = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(20));
        Hands::is_down(0x00)
    });
    hands.key(0x00, false);
    assert!(is_down, "the keys work here again");
    hands.moved((100.0, 100.0), (1, 1));
    wait_until("the mouse works here again", || {
        is_near(hands.pointer(), (100.0, 100.0))
    });

    #[cfg(feature = "icon")]
    if with_icon {
        std::thread::sleep(Duration::from_millis(600));
        hands.cross(&mut peer, screen);
        come_home_by_the_menu(&mut peer);
        wait_until("the menu has brought it home", || {
            get_kvm_status(&daemon)["state"] == "home"
        });
    }

    // The other computer drives this one: what it moves is no use of the mouse here.
    std::thread::sleep(Duration::from_millis(600));
    peer.enter_and_get_lane_port(90, "right", 0.5);
    sweep(&mut peer, 90, None, (-6, 0));
    let is_driven = || get_kvm_status(&daemon)["sessions"][0]["route"] == 90;
    assert!(is_driven(), "{}", get_kvm_status(&daemon));
    wait_until("the mouse here takes it back", || {
        hands.moved((400.0, 300.0), (20, 20));
        !is_driven()
    });
    let back = peer.next_kvm();
    assert_eq!(back.packet_type, packet::TYPE_KVM_RETURN);
    assert_eq!(back.body["route"], 90, "the other computer is told");

    // Killed while it drives: the system gives everything back.
    std::thread::sleep(Duration::from_millis(600));
    hands.cross(&mut peer, screen);
    hands.key(0x00, true);
    assert!(!Hands::is_down(0x00), "it has the keys");
    hands.key(0x00, false);
    let pid = daemon.pid().expect("runs").to_string();
    let killed = std::process::Command::new("kill")
        .args(["-9", &pid])
        .status();
    assert!(killed.expect("kill").success());
    wait_until("mouse and keys work again", || {
        hands.moved((200.0, 100.0), (1, 1));
        hands.key(0x00, true);
        let is_down = Hands::is_down(0x00);
        hands.key(0x00, false);
        is_down && is_near(hands.pointer(), (200.0, 100.0))
    });
    drop(daemon);
}

// Issue 54. It uses the pointer and the only clipboard of the Mac, so CI runs it on its own.
#[cfg(target_os = "macos")]
#[test]
fn macos_text_copied_while_driven_is_sent_sooner() {
    use std::io::Write as _;

    if !require_specific("macos_text_copied_while_driven", "macos") {
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut daemon = DaemonGuard::start(DaemonOptions {
        allow: &["be-controlled", "clipboard"],
        ..DaemonOptions::default()
    });
    let mut peer = PairedPeer::connect_and_pair(&daemon, "7123456789abcdef0123456789abcdef");
    // One after the other, so each has to wait for the next look at the clipboard.
    let copy = |peer: &mut PairedPeer, name: &str, times: usize| {
        let start = Instant::now();
        for i in 0..times {
            let text = format!("{name} {i}");
            let pbcopy = Command::new("pbcopy")
                .stdin(std::process::Stdio::piped())
                .spawn();
            let mut pbcopy = pbcopy.expect("pbcopy");
            let mut stdin = pbcopy.stdin.take().expect("piped");
            stdin.write_all(text.as_bytes()).expect("written");
            drop(stdin);
            assert!(pbcopy.wait().expect("pbcopy").success());
            while peer.read_packet().body_str("content") != Some(&text) {}
        }
        start.elapsed()
    };
    copy(&mut peer, "ready", 1);
    peer.enter_and_get_lane_port(1, "left", 0.5);
    let driven = copy(&mut peer, "driven", 10);
    // At least 4.5 s if it did not look more often.
    assert!(driven < Duration::from_secs(4), "{driven:?}");
    peer.say(packet::TYPE_KVM_LEAVE, json!({ "route": 1 }));
    wait_until("nobody drives it", || {
        get_kvm_status(&daemon)["state"] == "home"
    });
    let at_rest = copy(&mut peer, "at rest", 4);
    assert!(at_rest > Duration::from_millis(1200), "{at_rest:?}");
    let _ = daemon.stop();
}

/// Nothing here can unlock the Mac again. So it has a switch of its own, and is the last step of the full run.
#[cfg(target_os = "macos")]
#[test]
fn the_pointer_comes_home_when_a_mac_locks() {
    if std::env::var_os("DESKWEAVE_TEST_LOCK").is_none_or(|on| on != "macos") {
        println!("the_pointer_comes_home_when_a_mac_locks: skipped (it locks the screen)");
        return;
    }
    let _guard = KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut daemon = DaemonGuard::start(DaemonOptions {
        allow: &["be-controlled", "control"],
        ..DaemonOptions::default()
    });
    let mut peer = beside_a_mac(&daemon);
    let bounds = core_graphics::display::CGDisplay::main().bounds();
    let hands = Hands::new();
    hands.cross(&mut peer, (bounds.size.width, bounds.size.height));
    assert_eq!(get_kvm_status(&daemon)["state"], "driving");

    let is_locked = || {
        let said = std::process::Command::new("ioreg")
            .args(["-n", "Root", "-d1"])
            .output();
        let said = String::from_utf8_lossy(&said.expect("ioreg").stdout).into_owned();
        said.contains("\"CGSSessionScreenIsLocked\"=Yes")
    };
    assert!(!is_locked());
    let login = "/System/Library/PrivateFrameworks/login.framework/Versions/Current/login";
    let lock = format!("import ctypes; ctypes.CDLL('{login}').SACLockScreenImmediate()");
    let asked = std::process::Command::new("python3")
        .args(["-c", &lock])
        .status();
    assert!(asked.expect("python3").success());
    let (start, mut locked) = (Instant::now(), None);
    // Somebody types on.
    while get_kvm_status(&daemon)["state"] != "home" {
        hands.key(0, true);
        hands.key(0, false);
        if locked.is_none() && is_locked() {
            locked = Some(Instant::now());
        }
        // Without input it can take two seconds.
        let late = locked.is_some_and(|at: Instant| at.elapsed() > Duration::from_millis(1500));
        assert!(!late, "the screen is locked, and the pointer is away");
        assert!(start.elapsed() < Duration::from_secs(15), "no lock");
    }
    println!(
        "home {:?} after the lock was seen",
        locked.map(|at| at.elapsed())
    );
    wait_until("the lock", is_locked);
    while peer.next_kvm().packet_type != packet::TYPE_KVM_LEAVE {}
    let _ = daemon.stop();
}
