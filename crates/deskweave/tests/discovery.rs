// SPDX-License-Identifier: GPL-3.0-only

mod common;

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::thread;
use std::time::Duration;

use common::{DaemonGuard, DaemonOptions, free_udp_port, wait_until};
use deskweave::packet::{self, Packet};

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
        a.find_device(&b.device_id)
            .is_some_and(|d| d["connected"] == true)
            && b.find_device(&a.device_id)
                .is_some_and(|d| d["connected"] == true)
    });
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

/// A daemon, and a device that it hears about.
struct Pair {
    daemon: DaemonGuard,
    udp_port: u16,
    id: String,
}

impl Pair {
    /// IDs of `0` are lower than the daemon's, and IDs of `z` are higher.
    fn new(id: char) -> Self {
        let udp_port = free_udp_port();
        let daemon = DaemonGuard::start(DaemonOptions {
            udp_port: udp_port.to_string(),
            ..DaemonOptions::default()
        });
        let id = id.to_string().repeat(32);
        Self {
            daemon,
            udp_port,
            id,
        }
    }

    /// Announces the device. The daemon calls the returned listener.
    fn announce(&self) -> TcpListener {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("address").port();
        let announcement = packet::encode(&Packet::udp_announcement(&self.id, "Peer", port));
        let udp = UdpSocket::bind("127.0.0.1:0").expect("bind");
        udp.send_to(&announcement, ("127.0.0.1", self.udp_port))
            .expect("announce");
        listener
    }

    fn daemon_calls(&self) -> TcpStream {
        let listener = self.announce();
        let mut call = None;
        wait_until("the daemon calls", || {
            call = listener.accept().ok();
            call.is_some()
        });
        call.expect("a call").0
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
        let identity = Packet::connection_identity(&self.id, "Peer", target);
        call.write_all(&packet::encode(&identity))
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
    let its_call = lower.daemon_calls();
    let mut call = lower.connect(); // open until the end: losing it is a warning too
    assert!(lower.is_accepted(&mut call, true));
    drop(its_call); // refused by the device: no reason for a warning
    wait_until("the end of the daemon's call", || lower.log_has(CALLED_US));
    assert!(!lower.log_has(FAILED));

    let higher = Pair::new('z');
    let its_call = higher.daemon_calls();
    assert!(!higher.is_accepted(&mut higher.connect(), true));
    drop(its_call); // now both have failed
    wait_until("a warning", || higher.log_has(FAILED));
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
    let pair = Pair::new('0');
    let mut first = pair.connect();
    thread::sleep(Duration::from_millis(600)); // one connection per address in 500 ms
    let mut second = pair.connect();
    assert!(pair.is_accepted(&mut first, true));
    assert!(!pair.is_accepted(&mut second, true));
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
