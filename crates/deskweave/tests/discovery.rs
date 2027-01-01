// SPDX-License-Identifier: GPL-3.0-only

mod common;

use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
use std::thread;
use std::time::{Duration, Instant};

use common::peer::{RawLinkPeer, make_cert_with_cn, matching_ck, raw_client_cfg, write_trusted};
use common::{DaemonGuard, DaemonOptions, free_udp_port, wait_until};
use deskweave::limits::{MAX_CALLS_PER_SENDER, PAIR_FAIL_LIMIT, RATE_LIMIT_WINDOW};
use deskweave::netif;
use deskweave::packet::{self, Packet};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde_json::json;
use socket2::{Domain, Protocol, Socket, Type};

#[test]
fn udp_announcement_discovers_and_connects() {
    let port_p = free_udp_port();
    let a = DaemonGuard::start(DaemonOptions {
        udp_port: port_p.to_string(),
        device_name: Some("Listener".to_owned()),
        ..DaemonOptions::default()
    });
    let b = DaemonGuard::start(DaemonOptions {
        udp_port: "0".to_owned(),
        discovery_targets: format!("127.0.0.1:{port_p}"),
        device_name: Some("Announcer".to_owned()),
        ..DaemonOptions::default()
    });

    wait_until("A and B connected via UDP discovery", || {
        common::are_connected(&a, &b)
    });
}

/// As a program that shares the port with nobody.
fn keep(port: u16) -> std::io::Result<Socket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    #[cfg(windows)]
    socket.set_exclusive_address(true)?;
    socket.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port).into())?;
    Ok(socket)
}

#[test]
fn a_taken_port_only_makes_the_search_deaf() {
    let (port, port_b) = (free_udp_port(), free_udp_port());
    let other_program = keep(port).expect("bind");
    let start = || {
        DaemonGuard::start(DaemonOptions {
            udp_port: port.to_string(),
            discovery_targets: format!("127.0.0.1:{port_b}"),
            ..DaemonOptions::default()
        })
    };
    let blocked = |d: &DaemonGuard| {
        let status = d.ipc_call("status", serde_json::Map::new());
        status.result.expect("a status")["udp_blocked"].clone()
    };
    let a = start();
    assert_eq!(blocked(&a), true);
    let said = a.run_cli(&["status"]);
    let said = String::from_utf8_lossy(&said.stdout);
    let line = format!("udp port {port} is in use by another program");
    assert!(said.contains(&line), "{said}");

    // One that comes later is found by a search here, and the two can be paired.
    let b = DaemonGuard::start(DaemonOptions {
        udp_port: port_b.to_string(),
        ..DaemonOptions::default()
    });
    assert_eq!(blocked(&b), false);
    assert!(a.run_cli(&["refresh"]).status.success());
    a.wait_for_link(&b.device_id);
    b.wait_for_link(&a.device_id);
    common::pair_by_number(&a, &b);

    // The next start hears again. Who wants the port for itself after that does not get it.
    drop(other_program);
    assert_eq!(blocked(&a), true, "only a start tries again");
    let again = start();
    assert_eq!(blocked(&again), false);
    assert!(keep(port).is_err());
    assert_eq!(blocked(&again), false);
}

#[test]
fn own_udp_announcement_is_ignored() {
    let port_p = free_udp_port();
    let a = DaemonGuard::start(DaemonOptions {
        udp_port: port_p.to_string(),
        discovery_targets: format!("127.0.0.1:{port_p}"),
        ..DaemonOptions::default()
    });

    thread::sleep(Duration::from_millis(1000));
    assert!(a.devices_json().is_empty());
}

#[test]
fn loopback_announcement_ignored_without_test_mode() {
    let port_p = free_udp_port();
    let a = DaemonGuard::start(DaemonOptions {
        udp_port: port_p.to_string(),
        test_mode: false,
        ..DaemonOptions::default()
    });

    let sender = UdpSocket::bind("127.0.0.1:0").expect("bind sender");
    let pkt = Packet::udp_announcement("55555555555555555555555555555555", "Fake", 1716);
    sender
        .send_to(&packet::encode(&pkt), format!("127.0.0.1:{port_p}"))
        .expect("send udp");

    thread::sleep(Duration::from_millis(1000));
    assert!(a.devices_json().is_empty());
}

#[test]
fn refresh_returns_number_of_targets() {
    let port1 = free_udp_port();
    let port2 = free_udp_port();
    let a = DaemonGuard::start(DaemonOptions {
        discovery_targets: format!("127.0.0.1:{port1},127.0.0.1:{port2}"),
        ..DaemonOptions::default()
    });

    let out = a.run_cli(&["refresh"]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "announced to 2 address(es)"
    );
}

/// A daemon that also listens to mDNS, at this port.
#[cfg(feature = "mdns")]
fn in_mdns() -> (DaemonOptions, u16) {
    let port = free_udp_port();
    let options = DaemonOptions {
        mdns: true,
        mdns_port: Some(port),
        ..DaemonOptions::default()
    };
    (options, port)
}

/// A daemon, and a device that it hears about.
struct Pair {
    daemon: DaemonGuard,
    udp_port: u16,
    id: String,
}

impl Pair {
    /// IDs of `0` are lower than the daemon's, and IDs of `z` are higher.
    fn new(id: char) -> Self {
        Self::start(id, DaemonOptions::default())
    }

    /// Also with the port for mDNS answers.
    #[cfg(feature = "mdns")]
    fn with_mdns(id: char) -> (Self, u16) {
        let (options, port) = in_mdns();
        (Self::start(id, options), port)
    }

    fn start(id: char, options: DaemonOptions) -> Self {
        let udp_port = free_udp_port();
        let daemon = DaemonGuard::start(DaemonOptions {
            udp_port: udp_port.to_string(),
            ..options
        });
        let id = id.to_string().repeat(32);
        Self {
            daemon,
            udp_port,
            id,
        }
    }

    /// Waits until the daemon calls the listener of [`Pair::announce`].
    fn answer(listener: &TcpListener) -> TcpStream {
        let mut call = None;
        wait_until("the daemon calls", || {
            call = listener.accept().ok();
            call.is_some()
        });
        call.expect("a call").0
    }

    /// Announces the device. The daemon calls the returned listener.
    fn announce(&self) -> TcpListener {
        self.announce_from(&UdpSocket::bind("127.0.0.1:0").expect("bind"), false)
    }

    fn announce_from(&self, udp: &UdpSocket, call_back: bool) -> TcpListener {
        let ip = udp.local_addr().expect("address").ip();
        let listener = TcpListener::bind((ip, 0)).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("address").port();
        let kind = if call_back {
            Packet::call_back
        } else {
            Packet::udp_announcement
        };
        let announcement = packet::encode(&kind(&self.id, "Peer", port));
        udp.send_to(&announcement, (ip, self.udp_port))
            .expect("announce");
        listener
    }

    fn daemon_calls(&self) -> TcpStream {
        Self::answer(&self.announce())
    }

    fn connect(&self) -> TcpStream {
        let call = TcpStream::connect(("127.0.0.1", self.daemon.tcp_port)).expect("connect");
        call.set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        call
    }

    /// Whether the daemon starts TLS on this call. Otherwise it hangs up.
    fn is_accepted(&self, call: &mut TcpStream, targeted: bool) -> bool {
        let target = targeted.then_some((self.daemon.device_id.as_str(), 8));
        self.takes(call, &Packet::connection_identity(&self.id, "Peer", target))
    }

    /// Whether the daemon hangs up when the device has proved who it is, without its own encrypted identity.
    #[cfg(target_os = "linux")]
    fn is_refused_after_tls(
        &self,
        mut call: TcpStream,
        (cert, key): (CertificateDer<'static>, PrivateKeyDer<'static>),
    ) -> bool {
        let target = Some((self.daemon.device_id.as_str(), 8));
        let identity = Packet::connection_identity(&self.id, "Peer", target);
        call.write_all(&packet::encode(&identity))
            .expect("send identity");
        let tls =
            rustls::ServerConnection::new(common::peer::raw_server_cfg(cert, key)).expect("tls");
        let mut tls = rustls::StreamOwned::new(tls, call);
        let came = tls.read(&mut [0; 1]);
        assert!(!tls.conn.is_handshaking(), "{came:?}");
        came.map_or_else(|e| e.kind() != ErrorKind::WouldBlock, |n| n == 0)
    }

    fn takes(&self, call: &mut TcpStream, identity: &Packet) -> bool {
        call.write_all(&packet::encode(identity))
            .expect("send identity");
        match call.read(&mut [0; 1]) {
            Ok(n) => n == 1,
            Err(e) if e.kind() == ErrorKind::ConnectionReset => false,
            Err(e) => panic!("no answer to the call: {e}"),
        }
    }

    fn log_has(&self, text: &str) -> bool {
        self.daemon.stderr_text().contains(text)
    }
}

const FAILED: &str = "tls handshake failed";
const CALLED_US: &str = "the device has called us";

#[test]
fn of_two_crossed_calls_the_one_from_the_lower_id_stays() {
    let lower = Pair::new('0');
    let listener = lower.announce();
    let its_call = Pair::answer(&listener);
    let mut call = lower.connect(); // open until the end: losing it is a warning too
    assert!(lower.is_accepted(&mut call, true));
    drop(its_call); // refused by the device: no reason for a warning
    wait_until("the end of the daemon's call", || lower.log_has(CALLED_US));
    assert!(!lower.log_has(FAILED));
    thread::sleep(Duration::from_millis(1300));
    assert!(listener.accept().is_err(), "it did not fail");

    let higher = Pair::new('z');
    let its_call = higher.daemon_calls();
    assert!(!higher.is_accepted(&mut higher.connect(), true));
    drop(its_call); // now both have failed
    wait_until("a warning", || higher.log_has(FAILED));
}

/// On a slow way the device can have taken both calls. The caller of the weaker one decides, and we do not say who we are on
/// ours before that.
#[test]
fn a_call_of_ours_that_was_taken_ends_for_the_one_of_the_device() {
    for (id, theirs_stays) in [('0', true), ('0', false), ('z', true), ('z', false)] {
        let pair = Pair::new(id);
        let own = make_cert_with_cn(&pair.id);
        let our_call = pair.daemon_calls();
        if id == 'z' {
            // So long the daemon refuses a weaker call for its own.
            thread::sleep(RATE_LIMIT_WINDOW + Duration::from_millis(50));
        }
        let mut its_call = pair.connect();
        assert!(pair.is_accepted(&mut its_call, true));
        if !theirs_stays {
            drop(its_call);
            wait_until("the end of its call", || pair.log_has(FAILED));
        }
        let came = link(our_call, &pair.id, own).read(&mut [0; 1]);
        assert_eq!(matches!(came, Ok(1)), !theirs_stays, "{id}: {came:?}");
    }
}

/// The firewall of the device ends our calls. Then its own call is the only one that can work.
#[test]
fn after_a_failed_call_the_device_may_call_at_once() {
    let pair = Pair::new('z');
    drop(pair.daemon_calls());
    wait_until("the failed call", || pair.log_has(FAILED));
    assert!(pair.is_accepted(&mut pair.connect(), true));
}

/// Without this, two devices stay apart until one of them is started again.
#[test]
fn a_failed_call_is_tried_once_more() {
    // If both are calling, the higher ID goes first.
    let tried = |id, wait| {
        let pair = Pair::new(id);
        let listener = pair.announce();
        let start = Instant::now();
        drop(Pair::answer(&listener));
        drop(Pair::answer(&listener));
        assert!(start.elapsed() >= Duration::from_millis(wait), "{id}");
        thread::sleep(Duration::from_millis(2500));
        assert!(listener.accept().is_err(), "a third call");
    };
    thread::scope(|s| {
        s.spawn(|| tried('0', 1000));
        s.spawn(|| tried('z', 2100));
    });
}

/// A firewall may keep our call open until the device has called.
#[test]
fn a_device_that_has_called_is_not_called_once_more() {
    let pair = Pair::new('0');
    let udp = UdpSocket::bind("127.0.0.1:0").expect("bind");
    udp.set_nonblocking(true).expect("nonblocking");
    let listener = pair.announce_from(&udp, false);
    let call = Pair::answer(&listener);
    thread::sleep(Duration::from_millis(600)); // now they are not at the same time
    let credentials = make_cert_with_cn(&pair.id);
    let capabilities = common::capabilities();
    let link = RawLinkPeer::try_connect(&pair.daemon, &pair.id, "Peer", capabilities, credentials);
    let _link = link.expect("its first call is taken");
    thread::sleep(Duration::from_millis(600)); // the failure is no longer that of a crossed call
    drop(call);
    wait_until("the end of the daemon's call", || pair.log_has(CALLED_US));
    thread::sleep(Duration::from_millis(1300));
    assert!(listener.accept().is_err());
    assert!(!pair.log_has(FAILED), "no reason for a warning");
    assert!(udp.recv(&mut [0; 8192]).is_err(), "asked to call back");
}

/// A firewall may also let the call through and stay silent.
#[test]
fn a_call_without_an_answer_is_tried_once_more() {
    let pair = Pair::new('0');
    let listener = pair.announce();
    let _silent = Pair::answer(&listener);
    drop(Pair::answer(&listener));
}

/// Nothing else would bring it back before it announces itself once more, and that may take hours.
#[test]
fn a_device_that_announces_itself_during_a_second_call_that_fails_is_called() {
    let pair = Pair::new('0');
    let listener = pair.announce();
    drop(Pair::answer(&listener));
    let second = Pair::answer(&listener);
    let again = pair.announce();
    thread::sleep(Duration::from_millis(50)); // the daemon hears it before the call ends
    drop(second);
    drop(Pair::answer(&again));
}

/// Else two devices that both cannot be called would ask each other for ever.
#[test]
fn a_request_to_call_back_is_not_answered_with_another_one() {
    for (request, asks) in [(false, true), (true, false)] {
        let pair = Pair::new('0');
        let udp = UdpSocket::bind("127.0.0.1:0").expect("bind");
        udp.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("read timeout");
        let listener = pair.announce_from(&udp, request);
        drop(Pair::answer(&listener));
        let mut buf = [0; 8192];
        let answer = udp.recv(&mut buf).map(|n| packet::decode(&buf[..n]));
        assert_eq!(answer.is_ok(), asks, "{request}");
        if let Ok(answer) = answer {
            assert_eq!(answer.expect("a packet").body["callBack"], true);
        }
        drop(Pair::answer(&listener)); // tried once more in any case
    }
}

/// KDE Connect on a computer also asks to be called back, but it does not say that it was asked.
#[test]
fn a_kde_connect_that_cannot_be_called_is_asked_only_a_few_times() {
    let pair = Pair::new('0');
    let udp = UdpSocket::bind("127.0.0.1:0").expect("bind");
    udp.set_nonblocking(true).expect("nonblocking");
    let asked = |time, enough| {
        let (mut count, start) = (0, Instant::now());
        while start.elapsed() < Duration::from_millis(time) && count < enough {
            drop(pair.announce_from(&udp, false)); // nobody listens any more: the call fails
            thread::sleep(Duration::from_millis(20));
            while udp.recv(&mut [0; 8192]).is_ok() {
                count += 1;
            }
        }
        count
    };
    // Windows tries a closed port for 2 s before it gives up.
    let (time, once) = if cfg!(windows) {
        (20_000, 20_000)
    } else {
        (7000, 3000)
    };
    assert_eq!(asked(time, usize::MAX), PAIR_FAIL_LIMIT);

    // The daemon takes one call in 500 ms, and may have just tried one itself.
    drop(common::until_some("a link", || {
        let own = make_cert_with_cn(&pair.id);
        RawLinkPeer::try_connect(&pair.daemon, &pair.id, "Peer", common::capabilities(), own)
    }));
    wait_until("the end of the link", || pair.log_has("disconnected"));
    assert!(asked(once, 1) > 0, "it could be reached meanwhile");
}

/// A port where every call is handled by `handle`, in a thread of its own.
fn listen(handle: impl Fn(TcpStream) + Copy + Send + 'static) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("address").port();
    thread::spawn(move || {
        for call in listener.incoming().flatten() {
            thread::spawn(move || handle(call));
        }
    });
    port
}

/// Passes on everything from one side of a call to the other.
fn copy(mut from: TcpStream, mut to: TcpStream) {
    let _ = std::io::copy(&mut from, &mut to);
    let _ = to.shutdown(Shutdown::Both);
}

/// Two real daemons. The firewall of the one with the higher ID ends every call to it. The delays
/// make their calls cross: the firewall ends a call after the other one has been refused.
#[test]
fn a_firewall_on_one_side_does_not_keep_two_daemons_apart() {
    let mut pair = [(); 2].map(|()| {
        let udp_port = free_udp_port();
        let daemon = DaemonGuard::start(DaemonOptions {
            udp_port: udp_port.to_string(),
            ..DaemonOptions::default()
        });
        (daemon, udp_port)
    });
    pair.sort_by(|a, b| a.0.device_id.cmp(&b.0.device_id));
    let [(low, low_udp), (high, high_udp)] = pair;
    let firewall = listen(|_call| thread::sleep(Duration::from_millis(150)));
    let low_port = low.tcp_port;
    let slow_way_to_low = listen(move |call| {
        thread::sleep(Duration::from_millis(100));
        let on = TcpStream::connect(("127.0.0.1", low_port)).expect("connect");
        let (back_from, back_to) = (on.try_clone(), call.try_clone());
        thread::spawn(move || copy(back_from.expect("clone"), back_to.expect("clone")));
        copy(call, on);
    });

    let udp = UdpSocket::bind("127.0.0.1:0").expect("bind");
    for (id, tcp_port, to) in [
        (&high.device_id, firewall, low_udp),
        (&low.device_id, slow_way_to_low, high_udp),
    ] {
        let announcement = packet::encode(&Packet::udp_announcement(id, "Peer", tcp_port));
        udp.send_to(&announcement, ("127.0.0.1", to))
            .expect("announce");
    }
    wait_until("both are connected", || common::are_connected(&low, &high));
}

/// The end of an old call says nothing about the one that runs now.
#[test]
fn an_old_call_that_fails_does_not_open_the_way_for_a_crossed_one() {
    for _ in 0..5 {
        let pair = Pair::new('z');
        let old = pair.daemon_calls();
        thread::sleep(Duration::from_millis(600)); // one call to a device in 500 ms
        let start = Instant::now();
        let _new = pair.daemon_calls();
        drop(old);
        wait_until("the failed call", || pair.log_has(FAILED));
        let accepted = pair.is_accepted(&mut pair.connect(), true);
        // Later the calls are not crossed. A slow computer needs another try.
        if start.elapsed() < Duration::from_millis(500) {
            assert!(!accepted);
            return;
        }
    }
    panic!("this computer is too slow for this test");
}

/// The address in an mDNS answer can be that of somebody else.
#[cfg(feature = "mdns")]
#[test]
fn announcements_cannot_make_us_flood_an_address_with_calls() {
    let (options, mdns_port) = in_mdns();
    let _daemon = DaemonGuard::start(options);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let port = listener.local_addr().expect("address").port();
    let id = "0".repeat(32);
    let ip = "127.0.0.1".parse().expect("address");
    let answer = deskweave::mdns::build_response(&id, "Peer", "phone", port, &[ip], 120);
    let udp = UdpSocket::bind("127.0.0.1:0").expect("bind");
    let announce = || udp.send_to(&answer, ("127.0.0.1", mdns_port));
    announce().expect("announce");
    drop(Pair::answer(&listener));
    drop(Pair::answer(&listener)); // tried once more

    let mut calls = 0;
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(3000) {
        announce().expect("announce");
        thread::sleep(Duration::from_millis(1));
        // Each call fails at once.
        calls += listener.accept().map_or(0, |_| 1);
    }
    let most = start.elapsed().as_millis() / 500 + 1;
    assert!((1..=most).contains(&calls), "{calls} calls");
}

/// The calls that have come by now.
fn come(listener: &TcpListener) -> impl Iterator<Item = TcpStream> {
    std::iter::from_fn(|| {
        let (call, _) = listener.accept().ok()?;
        call.set_nonblocking(true).expect("nonblocking");
        Some(call)
    })
}

fn is_open(call: &mut TcpStream) -> bool {
    loop {
        match call.read(&mut [0; 1024]) {
            Ok(0) => return false,
            Ok(_) => {}
            Err(e) => return e.kind() == ErrorKind::WouldBlock,
        }
    }
}

/// Made-up devices with one address, and nobody has to answer our calls. `announce` gets the ID and
/// the port of each. A call counts until it ends, and not any longer.
fn only_a_few_calls_stay_open(devices: u64, time: Duration, announce: impl Fn(&str, u16)) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let port = listener.local_addr().expect("address").port();
    // We never answer, so each call ends by itself after a while. On a slow computer the first ones
    // end before the last announcement, and others may take their place.
    let (mut calls, mut most) = (Vec::new(), 0);
    for n in 0..devices {
        announce(&format!("{n:032}"), port);
        thread::sleep(time / u32::try_from(devices).expect("small"));
        calls.extend(come(&listener));
        calls.retain_mut(is_open);
        most = most.max(calls.len());
    }
    assert_eq!(most, MAX_CALLS_PER_SENDER);

    drop(calls);
    let last = "z".repeat(32);
    wait_until("a call to the last device", || {
        announce(&last, port);
        thread::sleep(Duration::from_millis(100));
        listener.accept().is_ok_and(|(mut call, _)| {
            call.set_nonblocking(false).expect("blocking");
            let mut identity = [0; 1024];
            let len = call.read(&mut identity).expect("an identity");
            String::from_utf8_lossy(&identity[..len]).contains(&last)
        })
    });
}

#[test]
fn made_up_devices_cannot_make_us_call_without_end() {
    let pair = Pair::new('0');
    let udp = UdpSocket::bind("127.0.0.1:0").expect("bind");
    // One announcement per address in 500 ms.
    only_a_few_calls_stay_open(7, Duration::from_millis(3600), |id, port| {
        let announcement = packet::encode(&Packet::udp_announcement(id, "Peer", port));
        udp.send_to(&announcement, ("127.0.0.1", pair.udp_port))
            .expect("announce");
    });
}

/// One packet can name many devices.
#[cfg(feature = "mdns")]
#[test]
fn made_up_devices_in_mdns_cannot_make_us_call_without_end() {
    let (_pair, mdns_port) = Pair::with_mdns('0');
    let udp = UdpSocket::bind("127.0.0.1:0").expect("bind");
    only_a_few_calls_stay_open(150, Duration::from_millis(1500), |id, port| {
        let answer = deskweave::mdns::build_response(id, "Peer", "phone", port, &[], 120);
        udp.send_to(&answer, ("127.0.0.1", mdns_port))
            .expect("announce");
    });
}

/// They also must not fill the list of the devices that we have just called.
#[cfg(all(feature = "mdns", target_os = "linux"))]
#[test]
fn made_up_devices_do_not_keep_a_real_one_out() {
    let (udp_port, mdns_port) = (free_udp_port(), free_udp_port());
    let _daemon = DaemonGuard::start(DaemonOptions {
        udp_port: udp_port.to_string(),
        mdns: true,
        mdns_port: Some(mdns_port),
        ..DaemonOptions::default()
    });
    let listener = TcpListener::bind(ELSEWHERE).expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let port = listener.local_addr().expect("address").port();
    let udp = UdpSocket::bind(ELSEWHERE).expect("bind");
    let made_up = UdpSocket::bind("127.0.0.1:0").expect("bind");
    let real = packet::encode(&Packet::udp_announcement(&"z".repeat(32), "Real", port));
    for n in 0..2 * deskweave::limits::MAX_TRACKED_KEYS {
        let id = format!("{n:032}");
        let answer = deskweave::mdns::build_response(&id, "Peer", "phone", 1, &[], 120);
        made_up
            .send_to(&answer, ("127.0.0.1", mdns_port))
            .expect("announce");
        if n % 50 == 0 {
            thread::sleep(Duration::from_millis(5)); // else the system throws them away
        }
    }
    udp.send_to(&real, ("127.0.0.1", udp_port))
        .expect("announce");
    drop(Pair::answer(&listener));
}

/// The limit is one for calls, not for devices behind one address.
#[test]
fn a_device_that_is_linked_does_not_count_as_a_call() {
    let mut pair = Pair::new('0');
    let links: Vec<_> = (0..=MAX_CALLS_PER_SENDER)
        .map(|n| {
            pair.id = format!("{n:032}");
            let own = make_cert_with_cn(&pair.id);
            let link = link(pair.daemon_calls(), &pair.id, own);
            thread::sleep(RATE_LIMIT_WINDOW + Duration::from_millis(50));
            link
        })
        .collect();
    let devices = pair.daemon.devices_json();
    assert_eq!(devices.len(), links.len());
    assert!(devices.iter().all(|d| d["type"] == "phone"), "{devices:?}");
}

/// KDE Connect on Android sends this version as text.
#[test]
fn the_target_version_may_be_text() {
    for (version, accepted) in [(json!("8"), true), (json!("9"), false), (json!(9), false)] {
        let pair = Pair::new('0');
        let mut identity = Packet::connection_identity(&pair.id, "Peer", None);
        let body = &mut identity.body;
        body.insert("targetDeviceId".to_owned(), json!(pair.daemon.device_id));
        body.insert("targetProtocolVersion".to_owned(), version.clone());
        assert_eq!(
            pair.takes(&mut pair.connect(), &identity),
            accepted,
            "{version}"
        );
    }
}

/// `deskweave connect` does not know which device it calls, so its side cannot refuse the other call.
#[test]
fn a_crossed_call_by_address_gives_way() {
    let pair = Pair::new('0');
    let _its_call = pair.daemon_calls();
    assert!(!pair.is_accepted(&mut pair.connect(), false));
}

#[test]
fn a_repeated_call_is_refused_also_from_a_lower_id() {
    for _ in 0..5 {
        let pair = Pair::new('0');
        let start = Instant::now();
        let mut first = pair.connect();
        thread::sleep(Duration::from_millis(600)); // one connection per address in 500 ms
        let mut second = pair.connect();
        let accepted = [&mut first, &mut second].map(|call| pair.is_accepted(call, true));
        // The daemon waits 1 s for the identity, and forgets a call after 500 ms. Slower tells nothing.
        if start.elapsed() < Duration::from_millis(950) {
            assert_eq!(accepted, [true, false]);
            return;
        }
    }
    panic!("this computer is too slow for the test");
}

type Own = (CertificateDer<'static>, PrivateKeyDer<'static>);

fn copy_of((cert, key): &Own) -> Own {
    (cert.clone(), key.clone_key())
}

impl Pair {
    /// The device takes this call, and later the link ends.
    fn had_link(&self, call: TcpStream, own: &Own) {
        let linked = link(call, &self.id, copy_of(own));
        self.daemon.wait_for_link(&self.id);
        drop(linked);
        self.daemon.wait_for_the_end_of_the_link(&self.id);
        // Earlier the daemon would not listen to the next announcement.
        thread::sleep(deskweave::limits::RATE_LIMIT_WINDOW);
    }
}

/// Paired devices that have each taken a call somewhere, and have no link any more. With where that was, and what they
/// prove their names with.
fn known_devices(ids: &[char], options: DaemonOptions) -> (Pair, Vec<(TcpListener, Own)>) {
    let (tmp, udp_port) = (DaemonGuard::new_temp(), free_udp_port());
    let ids: Vec<_> = ids.iter().map(|id| id.to_string().repeat(32)).collect();
    let trust = |id| write_trusted(&tmp.path().join("data"), id, "desktop", Some(json!([])));
    let own: Vec<_> = ids.iter().map(|id| trust(id)).collect();
    let options = DaemonOptions {
        udp_port: udp_port.to_string(),
        ..options
    };
    let mut pair = Pair {
        daemon: DaemonGuard::start_in(tmp, options),
        udp_port,
        id: String::new(),
    };
    let had_link = |(id, own)| {
        pair.id = id;
        let there = pair.announce();
        pair.had_link(Pair::answer(&there), &own);
        (there, own)
    };
    let devices = ids.into_iter().zip(own).map(had_link).collect();
    (pair, devices)
}

fn known_device(id: char) -> (Pair, TcpListener, Own) {
    let (pair, mut devices) = known_devices(&[id], DaemonOptions::default());
    let (there, own) = devices.remove(0);
    (pair, there, own)
}

/// It announces a port that does not answer. Two calls in a second go to the right one: if those that wait took all places,
/// it would be four in nine seconds.
fn is_called_all_the_time(there: &TcpListener, announce: impl Fn(u16)) {
    let (_silent, port) = silent_port();
    let mut calls = 0;
    common::wait_for("twelve calls", Duration::from_secs(12), || {
        announce(port);
        calls += usize::from(there.accept().is_ok());
        calls == 12
    });
}

#[test]
fn a_paired_device_is_also_called_where_it_took_the_last_call() {
    let (pair, there, _) = known_device('z');
    let udp = UdpSocket::bind("127.0.0.1:0").expect("bind");
    is_called_all_the_time(&there, |port| {
        let announcement = packet::encode(&Packet::udp_announcement(&pair.id, "Peer", port));
        let sent = udp.send_to(&announcement, ("127.0.0.1", pair.udp_port));
        sent.expect("announce");
    });
}

#[cfg(feature = "mdns")]
#[test]
fn a_paired_device_in_mdns_is_also_called_where_it_took_the_last_call() {
    let (options, mdns_port) = in_mdns();
    let (pair, devices) = known_devices(&['z'], options);
    let udp = UdpSocket::bind("127.0.0.1:0").expect("bind");
    is_called_all_the_time(&devices[0].0, |port| {
        let answer = deskweave::mdns::build_response(&pair.id, "Peer", "desktop", port, &[], 120);
        let sent = udp.send_to(&answer, ("127.0.0.1", mdns_port));
        sent.expect("announce");
    });
}

#[test]
fn only_the_port_of_the_last_call_to_this_device_counts() {
    for (its, other) in [(0, 1), (1, 0)] {
        let (mut pair, devices) = known_devices(&['y', 'z'], DaemonOptions::default());
        pair.id = ["y", "z"][its].repeat(32);
        let there = pair.announce();
        pair.had_link(Pair::answer(&there), &devices[its].1);
        let not_there = [&devices[its].0, &devices[other].0];
        let _ = not_there.map(|port| come(port).count());
        let new = pair.announce();
        drop(Pair::answer(&new));
        drop(Pair::answer(&there));
        thread::sleep(Duration::from_millis(300));
        assert_eq!(not_there.map(|port| come(port).count()), [0, 0]);
    }
}

/// Whoever says at another address that he is the device does not learn its port, nor make us call there.
#[cfg(target_os = "linux")]
#[test]
fn at_another_address_a_paired_device_is_called_only_where_it_says() {
    let (pair, there, _) = known_device('z');
    let port = there.local_addr().expect("address").port();
    let same_port = TcpListener::bind((ELSEWHERE.0, port)).expect("bind");
    same_port.set_nonblocking(true).expect("nonblocking");
    let called = pair.announce_from(&UdpSocket::bind(ELSEWHERE).expect("bind"), false);
    drop(Pair::answer(&called));
    thread::sleep(Duration::from_millis(300));
    assert_eq!(come(&same_port).count(), 0);
}

/// Another program can be at one of the two ports. It takes our call first, and then says nothing.
#[test]
fn who_takes_our_call_with_another_certificate_does_not_end_the_right_one() {
    let (pair, there, own) = known_device('z');
    let other = make_cert_with_cn(&pair.id);
    let silent = pair.announce();
    let mut tls = take_call(Pair::answer(&silent), other);
    let right = Pair::answer(&there);
    tls.conn.complete_io(&mut tls.sock).expect("handshake");
    pair.daemon.wait_for_log("certificate changed for");
    let _link = link(right, &pair.id, own);
    pair.daemon.wait_for_link(&pair.id);
}

/// The call to a port without an answer ends later than the other one becomes the link.
#[test]
fn a_device_that_has_a_link_is_not_asked_to_call_back() {
    let (pair, there, own) = known_device('z');
    let udp = UdpSocket::bind("127.0.0.1:0").expect("bind");
    udp.set_read_timeout(Some(Duration::from_secs(2)))
        .expect("read timeout");
    let _silent = pair.announce_from(&udp, false);
    let _link = link(Pair::answer(&there), &pair.id, own);
    assert!(udp.recv(&mut [0; 8192]).is_err());
}

/// The first calls to a new port and to the last one end after 1.5 s.
#[test]
fn a_paired_device_at_a_new_port_may_answer_the_second_call_late() {
    let (pair, _there, own) = known_device('0');
    let new = pair.announce();
    let _first = Pair::answer(&new);
    let second = Pair::answer(&new);
    thread::sleep(Duration::from_millis(1800));
    let _link = link(second, &pair.id, own);
    pair.daemon.wait_for_link(&pair.id);
}

fn silent_port() -> (TcpListener, u16) {
    let silent = TcpListener::bind("127.0.0.1:0").expect("bind");
    silent.set_nonblocking(true).expect("nonblocking");
    let port = silent.local_addr().expect("address").port();
    (silent, port)
}

/// Also with the second calls, which come when the first have failed.
#[test]
fn only_a_few_calls_to_a_paired_device_stay_open() {
    let (pair, _there, _) = known_device('0');
    let (silent, port) = silent_port();
    let announcement = packet::encode(&Packet::udp_announcement(&pair.id, "Peer", port));
    let udp = UdpSocket::bind("127.0.0.1:0").expect("bind");
    let (mut calls, mut most) = (Vec::new(), 0);
    for _ in 0..9 {
        let sent = udp.send_to(&announcement, ("127.0.0.1", pair.udp_port));
        sent.expect("announce");
        // A call ends after 1.5 s, and the second one would come 1.1 s later. With this pause no announcement is so new
        // then that it alone is a reason against the second one.
        thread::sleep(Duration::from_millis(950));
        calls.extend(come(&silent));
        calls.retain_mut(is_open);
        most = most.max(calls.len());
    }
    assert!((1..=MAX_CALLS_PER_SENDER).contains(&most), "{most} calls");
}

/// Made-up devices, all with this port.
#[cfg(feature = "mdns")]
fn announce_made_up(mdns_port: u16, port: u16) {
    let udp = UdpSocket::bind("127.0.0.1:0").expect("bind");
    for n in 1..=MAX_CALLS_PER_SENDER {
        let id = format!("{n:032}");
        let answer = deskweave::mdns::build_response(&id, "Peer", "phone", port, &[], 120);
        let sent = udp.send_to(&answer, ("127.0.0.1", mdns_port));
        sent.expect("announce");
    }
}

#[cfg(feature = "mdns")]
#[test]
fn a_second_call_needs_a_place_too() {
    let (options, mdns_port) = in_mdns();
    let (pair, _devices) = known_devices(&['0'], options);
    let its = pair.announce();
    let _first = Pair::answer(&its);
    // It ends after 1.5 s, and the second one would come 1.1 s later.
    thread::sleep(Duration::from_millis(1700));
    let (silent, port) = silent_port();
    announce_made_up(mdns_port, port);
    thread::sleep(Duration::from_millis(1800));
    assert_eq!(come(&silent).count(), MAX_CALLS_PER_SENDER);
    assert_eq!(come(&its).count(), 0);
}

/// Until it ends, and not only for the 500 ms that each call counts.
#[cfg(feature = "mdns")]
#[test]
fn a_second_call_keeps_its_place() {
    let (options, mdns_port) = in_mdns();
    let (pair, _devices) = known_devices(&['0'], options);
    let its = pair.announce();
    let _calls = [Pair::answer(&its), Pair::answer(&its)];
    thread::sleep(Duration::from_millis(700));
    let (silent, port) = silent_port();
    announce_made_up(mdns_port, port);
    let mut calls = Vec::new();
    wait_until("the calls to the others", || {
        calls.extend(come(&silent));
        calls.len() >= MAX_CALLS_PER_SENDER - 1
    });
    thread::sleep(Duration::from_millis(300));
    calls.extend(come(&silent));
    assert_eq!(calls.len(), MAX_CALLS_PER_SENDER - 1);
}

/// Only a paired device gives its place back while it waits for the second call.
#[cfg(feature = "mdns")]
#[test]
fn made_up_devices_keep_their_places_until_the_second_call() {
    let (pair, mdns_port) = Pair::with_mdns('z');
    let (closed, port) = silent_port();
    drop(closed);
    announce_made_up(mdns_port, port);
    // Each call counts for 500 ms, also if it has ended.
    thread::sleep(Duration::from_millis(700));
    let its = pair.announce();
    thread::sleep(Duration::from_millis(200));
    assert_eq!(come(&its).count(), 0);
}

#[test]
fn a_device_that_is_calling_is_not_called_back() {
    let pair = Pair::new('0');
    let mut call = pair.connect();
    assert!(pair.is_accepted(&mut call, true));
    let listener = pair.announce();
    thread::sleep(Duration::from_millis(300));
    assert!(listener.accept().is_err());
}

/// A second address of this computer. macOS has none on loopback.
#[cfg(target_os = "linux")]
const ELSEWHERE: (&str, u16) = ("127.0.0.2", 0);

#[cfg(target_os = "linux")]
fn connect_from_elsewhere(pair: &Pair) -> TcpStream {
    use socket2::{Domain, Socket, Type};
    use std::net::SocketAddr;

    let call = Socket::new(Domain::IPV4, Type::STREAM, None).expect("socket");
    let address = |ip, port| SocketAddr::from((ip, port)).into();
    call.bind(&address([127, 0, 0, 2], 0)).expect("bind");
    call.connect(&address([127, 0, 0, 1], pair.daemon.tcp_port))
        .expect("connect");
    let call = TcpStream::from(call);
    call.set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    call
}

/// Takes a call of the daemon. The first use starts TLS.
fn take_call(
    mut call: TcpStream,
    (cert, key): Own,
) -> rustls::StreamOwned<rustls::ClientConnection, TcpStream> {
    call.set_nonblocking(false).expect("blocking");
    call.set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    let mut byte = [0; 1];
    while byte != *b"\n" {
        call.read_exact(&mut byte).expect("the daemon's identity");
    }
    let name = deskweave::tls::peer_server_name(call.peer_addr().expect("address").ip());
    let config = raw_client_cfg(matching_ck(cert, key));
    let tls = rustls::ClientConnection::new(config, name).expect("tls");
    rustls::StreamOwned::new(tls, call)
}

/// Takes a call of the daemon as the device `id`. The link is open as long as the returned value.
fn link(call: TcpStream, id: &str, own: Own) -> impl Read + use<> {
    let mut tls = take_call(call, own);
    let kind = "phone\u{1b}"; // the daemon cleans it
    let identity = Packet::encrypted_identity(id, "Peer", kind, &common::capabilities());
    tls.write_all(&packet::encode(&identity)).expect("identity");
    tls
}

/// A computer in two networks, or with a cable and Wi-Fi in one.
#[cfg(target_os = "linux")]
#[test]
fn a_device_with_two_addresses_gets_one_link() {
    let own = make_cert_with_cn(&"z".repeat(32)); // this takes time, and the calls must cross
    let pair = Pair::new('z');
    let first = pair.announce();
    let second = pair.announce_from(&UdpSocket::bind(ELSEWHERE).expect("bind"), false);
    let call = Pair::answer(&first);
    let its_call = connect_from_elsewhere(&pair);
    let _link = link(call, &pair.id, copy_of(&own));
    assert!(pair.is_refused_after_tls(its_call, own));
    thread::sleep(Duration::from_millis(1000));
    assert!(second.accept().is_err());
    pair.daemon.wait_for_log("connected \"Peer\"");
    assert!(!pair.log_has("disconnected"));
}

/// Whether the device gets in while somebody else does `attack` all the time: if its own call is
/// accepted, and if the daemon calls it after its announcement.
#[cfg(target_os = "linux")]
fn gets_in(pair: &Pair, mut attack: impl FnMut() + Send) -> (bool, bool) {
    use std::sync::atomic::{AtomicBool, Ordering};

    let done = AtomicBool::new(false);
    thread::scope(|s| {
        s.spawn(|| {
            let start = Instant::now();
            while !done.load(Ordering::Relaxed) && start.elapsed() < Duration::from_secs(20) {
                attack();
                thread::sleep(Duration::from_millis(5));
            }
        });
        thread::sleep(Duration::from_millis(1200));
        let accepted = pair.is_accepted(&mut pair.connect(), true);
        thread::sleep(Duration::from_millis(1200));
        let listener = pair.announce();
        // The daemon first gives the other one 500 ms, and a busy computer adds to that.
        let start = Instant::now();
        let mut called = listener.accept().is_ok();
        while !called && start.elapsed() < common::WAIT_TIMEOUT {
            thread::sleep(Duration::from_millis(25));
            called = listener.accept().is_ok();
        }
        done.store(true, Ordering::Relaxed);
        (accepted, called)
    })
}

/// The device has gone without a word, for example because its Wi-Fi is off.
#[cfg(target_os = "linux")]
#[test]
fn an_old_link_does_not_help_a_false_device_to_keep_the_real_one_out() {
    let pair = Pair::new('z');
    let own = make_cert_with_cn(&pair.id);
    let _dead = link(pair.daemon_calls(), &pair.id, own);
    wait_until("the link", || pair.log_has("connected \"Peer\""));
    thread::sleep(3 * RATE_LIMIT_WINDOW);
    let mut false_one = connect_from_elsewhere(&pair);
    let identity = Packet::connection_identity(&pair.id, "False", None);
    false_one
        .write_all(&packet::encode(&identity))
        .expect("send");
    thread::sleep(Duration::from_millis(100));
    assert!(pair.is_accepted(&mut pair.connect(), true));
}

/// Everybody in the network can learn the ID of a paired device, and say that he is that device.
#[cfg(target_os = "linux")]
#[test]
fn somebody_who_uses_the_id_of_a_device_cannot_keep_it_out() {
    let pair = Pair::new('z');
    let udp = UdpSocket::bind(ELSEWHERE).expect("bind");
    let silent = TcpListener::bind(ELSEWHERE).expect("bind");
    let port = silent.local_addr().expect("address").port();
    let announcement = packet::encode(&Packet::udp_announcement(&pair.id, "False", port));
    let announces = || {
        udp.send_to(&announcement, ("127.0.0.1", pair.udp_port))
            .expect("announce");
    };
    assert_eq!(gets_in(&pair, announces), (true, true), "announcements");

    let identity = packet::encode(&Packet::connection_identity(&pair.id, "False", None));
    let mut open = std::collections::VecDeque::new();
    let calls = || {
        let mut call = connect_from_elsewhere(&pair);
        let _ = call.write_all(&identity);
        open.push_back(call);
        if open.len() > 500 {
            open.pop_front(); // a test may have 1024 files open
        }
    };
    assert_eq!(gets_in(&pair, calls), (true, true), "calls");
}

/// An mDNS answer can name the address of the device itself, with a port where nobody answers.
#[cfg(all(feature = "mdns", target_os = "linux"))]
#[test]
fn somebody_who_uses_the_id_and_address_of_a_device_cannot_keep_it_out() {
    for once in [true, false] {
        let (pair, mdns_port) = Pair::with_mdns('z');
        let udp = UdpSocket::bind(ELSEWHERE).expect("bind");
        let silent = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = silent.local_addr().expect("address").port();
        let ip = "127.0.0.1".parse().expect("address");
        let answer = deskweave::mdns::build_response(&pair.id, "False", "phone", port, &[ip], 120);
        let answers = || {
            udp.send_to(&answer, ("127.0.0.1", mdns_port))
                .expect("announce");
        };
        if once {
            answers();
            thread::sleep(Duration::from_millis(100));
            drop(Pair::answer(&pair.announce()));
        } else {
            assert_eq!(gets_in(&pair, answers), (true, true));
        }
    }
}

/// Some routers pass on mDNS answers from another network. Then the sender is not the device.
#[cfg(all(feature = "mdns", target_os = "linux"))]
#[test]
fn a_device_behind_a_router_gets_one_link() {
    let own = make_cert_with_cn(&"z".repeat(32));
    let (pair, mdns_port) = Pair::with_mdns('z');
    let router = UdpSocket::bind(ELSEWHERE).expect("bind");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let port = listener.local_addr().expect("address").port();
    let its_ip = "127.0.0.1".parse().expect("address");
    let answer = deskweave::mdns::build_response(&pair.id, "Peer", "phone", port, &[its_ip], 120);
    router
        .send_to(&answer, ("127.0.0.1", mdns_port))
        .expect("announce");
    let call = Pair::answer(&listener);
    let its_call = pair.connect();
    let _link = link(call, &pair.id, copy_of(&own));
    assert!(pair.is_refused_after_tls(its_call, own));
}

/// What the daemon says of itself, once more from this address. `heard` is one of its targets.
fn repeat(pair: &Pair, heard: &UdpSocket, from: &UdpSocket) {
    assert!(pair.daemon.run_cli(&["refresh"]).status.success());
    let mut said = [0; 1024];
    let len = heard.recv(&mut said).expect("an announcement");
    let ip = from.local_addr().expect("address").ip();
    from.send_to(&said[..len], (ip, pair.udp_port))
        .expect("send");
}

/// A daemon that announces itself to the socket.
fn heard_pair() -> (Pair, UdpSocket) {
    let heard = UdpSocket::bind("127.0.0.1:0").expect("bind");
    heard
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    let options = DaemonOptions {
        discovery_targets: heard.local_addr().expect("address").to_string(),
        ..DaemonOptions::default()
    };
    let pair = Pair::start('z', options);
    heard.recv(&mut [0; 1024]).expect("that of its start");
    (pair, heard)
}

fn is_called(listener: &TcpListener) -> bool {
    thread::sleep(Duration::from_millis(400));
    listener.accept().is_ok()
}

#[test]
fn what_the_daemon_says_itself_keeps_nobody_out_at_its_address() {
    let (pair, heard) = heard_pair();
    // A real one, if this computer has any: loopback alone would not show whether the daemon knows its addresses.
    let ip = netif::adapters()
        .first()
        .map_or(Ipv4Addr::LOCALHOST, |a| a.ip);
    let udp = UdpSocket::bind((ip, 0)).expect("bind");
    for _ in 0..3 {
        repeat(&pair, &heard, &udp);
    }
    assert!(is_called(&pair.announce_from(&udp, false)));
}

#[test]
fn another_one_at_the_address_of_the_daemon_has_one_turn_in_half_a_second() {
    let mut pair = Pair::new('z');
    let udp = UdpSocket::bind("127.0.0.1:0").expect("bind");
    let first = pair.announce_from(&udp, false);
    pair.id = "y".repeat(32);
    let second = pair.announce_from(&udp, false);
    assert!(is_called(&first) && !is_called(&second));
    assert!(is_called(&pair.announce_from(&udp, false)));
}

/// macOS has no second address of its own without an administrator.
#[cfg(not(target_os = "macos"))]
#[test]
fn from_another_address_what_the_daemon_has_said_counts_too() {
    let (pair, heard) = heard_pair();
    let udp = UdpSocket::bind("127.0.0.2:0").expect("bind");
    repeat(&pair, &heard, &udp);
    assert!(!is_called(&pair.announce_from(&udp, false)));
    thread::sleep(RATE_LIMIT_WINDOW);
    assert!(is_called(&pair.announce_from(&udp, false)));
}

/// Two accounts of one computer: one address, and one port for the search. Without mDNS each announcement counts. Only Linux
/// has an address of loopback for all who listen; on Windows this was tried with two real accounts.
#[cfg(target_os = "linux")]
#[test]
fn two_at_one_address_are_together_soon_after_each_new_start() {
    let udp_port = free_udp_port();
    let options = || DaemonOptions {
        udp_port: udp_port.to_string(),
        discovery_targets: format!("127.255.255.255:{udp_port}"),
        ..DaemonOptions::default()
    };
    let a = DaemonGuard::start(options());
    thread::sleep(RATE_LIMIT_WINDOW);
    let mut b = DaemonGuard::start(options());
    wait_until("they find each other", || common::are_connected(&a, &b));
    common::pair_by_number(&a, &b);

    let mut waited = Duration::ZERO;
    for round in 0..6 {
        // Each call counts for so long, and this is about the announcements.
        thread::sleep(RATE_LIMIT_WINDOW);
        if round % 2 == 0 {
            b.crash();
        } else {
            b.stop();
        }
        a.wait_for_the_end_of_the_link(&b.device_id);
        // As `a` does by itself at some time after the end of a link.
        assert!(a.run_cli(&["refresh"]).status.success());
        b = b.again(options());
        let start = Instant::now();
        wait_until("they are together", || common::are_connected(&a, &b));
        waited += start.elapsed();
    }
    // If one of them is not heard, the next call comes after 2.2 s.
    assert!(waited < Duration::from_secs(5), "{waited:?} in all");
}
