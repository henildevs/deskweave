// SPDX-License-Identifier: GPL-3.0-only

mod common;

use std::io::{Read, Write};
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

/// Two computers that find each other call each other at the same time.
#[test]
fn of_two_crossed_calls_the_one_from_the_lower_id_stays() {
    for (id, stays) in [("0".repeat(32), true), ("z".repeat(32), false)] {
        let udp_port = free_udp_port();
        let a = DaemonGuard::start(DaemonOptions {
            udp_port: udp_port.to_string(),
            ..DaemonOptions::default()
        });
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("address").port();
        let announcement = packet::encode(&Packet::udp_announcement(&id, "Peer", port));
        let udp = UdpSocket::bind("127.0.0.1:0").expect("bind");
        udp.send_to(&announcement, ("127.0.0.1", udp_port))
            .expect("announce");
        let _its_call = listener.accept().expect("the daemon calls");

        let call = || {
            let mut call = TcpStream::connect(("127.0.0.1", a.tcp_port)).expect("connect");
            let limit = Some(Duration::from_secs(5));
            call.set_read_timeout(limit).expect("read timeout");
            let identity = packet::encode(&Packet::connection_identity(&id, "Peer", None));
            call.write_all(&identity).expect("send identity");
            // The daemon starts TLS, or it hangs up.
            matches!(call.read(&mut [0; 1]), Ok(1))
        };
        assert_eq!(call(), stays, "call from {id}");
    }
}
