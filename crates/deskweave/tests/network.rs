// SPDX-License-Identifier: GPL-3.0-only

#![cfg(feature = "mdns")]

mod common;

use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use common::watcher::Watcher;
use common::{DaemonGuard, DaemonOptions, free_udp_port};
#[cfg(target_os = "linux")]
use deskweave::{
    identity,
    trust::{TrustStore, TrustedDevice},
};
use deskweave::{mdns, netif};
use serde_json::Value;
#[cfg(target_os = "linux")]
use serde_json::json;
use socket2::{Domain, Protocol, Socket, Type};

/// Held by a test that changes this computer's addresses, and by one that compares them.
static ADDRESSES: Mutex<()> = Mutex::new(());

#[cfg(target_os = "macos")]
fn wait_until_timeout<F: FnMut() -> bool>(desc: &str, timeout: Duration, mut cond: F) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cond() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out waiting for: {desc}");
}

#[test]
fn status_json_has_ranked_addresses_mdns_and_announce_targets() {
    let _addresses = ADDRESSES.lock().unwrap_or_else(PoisonError::into_inner);
    let mdns_port = free_udp_port();
    let d = DaemonGuard::start(DaemonOptions {
        mdns: true,
        mdns_port: Some(mdns_port),
        discovery_targets_unset: true,
        ..DaemonOptions::default()
    });

    let out = d.run_cli(&["status", "--json"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let val: Value = serde_json::from_slice(&out.stdout).expect("valid status --json output");

    let expected_addrs: Vec<String> =
        netif::rank(netif::adapters(), netif::default_iface().as_deref())
            .into_iter()
            .map(|a| a.ip.to_string())
            .collect();
    let got_addrs: Vec<String> = val["addresses"]
        .as_array()
        .expect("addresses array")
        .iter()
        .map(|v| v.as_str().expect("address string").to_owned())
        .collect();
    assert_eq!(got_addrs, expected_addrs);
    assert_eq!(val["mdns"], true);
    assert!(val["announce_targets"].as_u64().expect("announce_targets") >= 1);
}

#[test]
fn mdns_discovery_connects_two_daemons() {
    if std::env::var("DESKWEAVE_TEST_MULTICAST").as_deref() != Ok("1") {
        println!("skipped: set DESKWEAVE_TEST_MULTICAST=1");
        return;
    }

    let mdns_port = free_udp_port();
    let a = DaemonGuard::start(DaemonOptions {
        mdns: true,
        mdns_port: Some(mdns_port),
        udp_port: "0".to_owned(),
        discovery_targets: String::new(),
        device_name: Some("MdnsA".to_owned()),
        ..DaemonOptions::default()
    });
    let b = DaemonGuard::start(DaemonOptions {
        mdns: true,
        mdns_port: Some(mdns_port),
        udp_port: "0".to_owned(),
        discovery_targets: String::new(),
        device_name: Some("MdnsB".to_owned()),
        ..DaemonOptions::default()
    });

    // A busy Mac of GitHub once took a little over 5 s.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if a.find_device(&b.device_id)
            .is_some_and(|d| d["connected"] == true)
            && b.find_device(&a.device_id)
                .is_some_and(|d| d["connected"] == true)
        {
            break;
        }
        if Instant::now() >= deadline {
            panic!(
                "timed out waiting for: A and B connected via mDNS\n--- A ---\n{}\n--- B ---\n{}",
                a.stderr_text(),
                b.stderr_text()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    println!(
        "ran: mDNS discovery connected {} <-> {}",
        a.device_id, b.device_id
    );
}

#[cfg(target_os = "linux")]
#[test]
fn network_change_linux_announces_on_new_dummy_interface() {
    if std::env::var("DESKWEAVE_TEST_NETCHANGE").as_deref() != Ok("1") {
        println!("skipped: set DESKWEAVE_TEST_NETCHANGE=1");
        return;
    }

    // Released last, after the address is gone again.
    let _addresses = ADDRESSES.lock().unwrap_or_else(PoisonError::into_inner);

    struct DummyGuard;
    impl Drop for DummyGuard {
        fn drop(&mut self) {
            let _ = std::process::Command::new("sudo")
                .args(["ip", "link", "del", "dw0"])
                .status();
        }
    }

    // Two phones paired earlier: one was last seen in the network that comes up, one elsewhere.
    let tmp = DaemonGuard::new_temp();
    let mut trust = TrustStore::load(&tmp.path().join("data")).expect("trust store");
    for address in [[10, 77, 0, 7], [10, 78, 0, 7]] {
        let (device_id, _, cert_pem, _) = identity::generate_self_signed().expect("certificate");
        let cert_der = identity::parse_cert_pem(&cert_pem).expect("parse");
        let phone = TrustedDevice {
            device_id,
            device_name: "Phone".to_owned(),
            device_type: "phone".to_owned(),
            protocol_version: 8,
            cert_der: cert_der.to_vec(),
            cert_pem,
            paired_at: 0,
            last_address: Some(address.into()),
            allow: Some(Vec::new()),
            label: None,
            colour: None,
            own_colour: None,
            last_seen: None,
            follows: false,
        };
        trust.keep(phone).wait().expect("save");
    }

    let mdns_port = free_udp_port();
    let options = DaemonOptions {
        mdns: true,
        mdns_port: Some(mdns_port),
        discovery_targets_unset: true,
        log_filter: Some("deskweave=debug".to_owned()),
        hears_network: true,
        ..DaemonOptions::default()
    };
    let d = DaemonGuard::start_in(tmp, options);

    let mut watcher = Watcher::start(&d, json!({})).expect("watch");
    let cleanup = DummyGuard;
    for args in [
        &["ip", "link", "add", "dw0", "type", "dummy"][..],
        &["ip", "addr", "add", "10.77.0.1/24", "dev", "dw0"][..],
        &["ip", "link", "set", "dw0", "up"][..],
    ] {
        let status = std::process::Command::new("sudo")
            .args(args)
            .status()
            .expect("run sudo ip");
        assert!(status.success(), "command sudo {args:?} failed: {status}");
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let log = d.stderr_text();
        if log.contains("network changed")
            && log.contains("10.77.0.255:1716")
            && log.contains("10.77.0.7:1716")
        {
            assert!(!log.contains("10.78.0.7:1716"), "not in our network: {log}");
            break;
        }
        if Instant::now() >= deadline {
            panic!(
                "timed out waiting for: daemon detects dw0 network change\n--- stderr ---\n{log}"
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    watcher.hears("settings");

    // Whoever is connected in a network that is gone is not here, and at once. After a short break it
    // is the same link, after a long one the link is over.
    let other = DaemonGuard::start(DaemonOptions::default());
    let out = d.run_cli(&["connect", &format!("10.77.0.1:{}", other.tcp_port)]);
    assert!(out.status.success(), "{out:?}");
    let is_connected = || {
        let device = d.find_device(&other.device_id);
        device.is_some_and(|device| device["connected"] == true)
    };
    let logged = |text: &str| d.stderr_text().matches(text).count();
    let address = |what: &str, address: &str| {
        let args = ["ip", "addr", what, address, "dev", "dw0"];
        let status = std::process::Command::new("sudo").args(args).status();
        assert!(status.expect("run sudo ip").success());
    };
    // The daemon waits 2 s and then 10 s.
    let limit = 3 * common::WAIT_TIMEOUT;
    let looked = "looked again at 1 links";
    common::wait_until("connected", is_connected);
    address("add", "10.79.0.1/24");
    common::wait_until("the new address is used", || logged("10.79.0.255:1716") > 0);
    assert!(is_connected(), "its network is still there");

    let changes = logged("network changed");
    address("del", "10.77.0.1/24");
    common::wait_until("not here", || !is_connected());
    common::wait_until("the change", || logged("network changed") > changes);
    address("add", "10.77.0.1/24");
    common::wait_until("here again", is_connected);
    common::wait_for("the second look", limit, || logged(looked) == 1);
    assert!(is_connected());
    assert_eq!(logged("disconnected"), 0, "it was a short break");

    // Away for a moment only: the list is the same afterwards. An app that asked meanwhile is told.
    watcher.lines();
    address("del", "10.77.0.1/24");
    assert!(!is_connected());
    address("add", "10.77.0.1/24");
    watcher.hears("settings");
    assert!(is_connected());

    drop(cleanup);
    common::wait_until("gone with the network", || !is_connected());
    common::wait_for("the link is over", limit, || logged("disconnected") == 1);

    for line in d.stderr_text().lines() {
        if line.contains("network changed") || line.contains("10.77.0.255:1716") {
            println!("ran: {line}");
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn network_change_macos_sees_loopback_alias_event() {
    if std::env::var("DESKWEAVE_TEST_NETCHANGE").as_deref() != Ok("1") {
        println!("skipped: set DESKWEAVE_TEST_NETCHANGE=1");
        return;
    }

    // Released last, after the address is gone again.
    let _addresses = ADDRESSES.lock().unwrap_or_else(PoisonError::into_inner);

    struct AliasGuard;
    impl Drop for AliasGuard {
        fn drop(&mut self) {
            let _ = std::process::Command::new("sudo")
                .args(["ifconfig", "lo0", "-alias", "10.77.0.1"])
                .status();
        }
    }

    let mdns_port = free_udp_port();
    let d = DaemonGuard::start(DaemonOptions {
        mdns: true,
        mdns_port: Some(mdns_port),
        discovery_targets_unset: true,
        log_filter: Some("deskweave=debug".to_owned()),
        hears_network: true,
        ..DaemonOptions::default()
    });

    let _cleanup = AliasGuard;
    let status = std::process::Command::new("sudo")
        .args(["ifconfig", "lo0", "alias", "10.77.0.1/32"])
        .status()
        .expect("run sudo ifconfig");
    assert!(status.success(), "sudo ifconfig alias failed: {status}");

    wait_until_timeout(
        "daemon sees network event on macOS",
        Duration::from_secs(5),
        || d.stderr_text().contains("network event"),
    );
    for line in d.stderr_text().lines() {
        if line.contains("network event") {
            println!("ran: {line}");
            break;
        }
    }
}

#[test]
fn mdns_sends_goodbye_ttl_zero_on_shutdown() {
    expect_goodbye(|d| assert_eq!(d.stop().code(), Some(0)));
}

#[test]
fn mdns_sends_goodbye_when_it_is_turned_off() {
    expect_goodbye(|d| assert!(d.run_cli(&["feature", "off", "mdns"]).status.success()));
}

fn expect_goodbye(end: impl FnOnce(&mut DaemonGuard)) {
    let mdns_port = free_udp_port();
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).expect("create sock");
    sock.set_reuse_address(true).expect("reuseaddr");
    #[cfg(unix)]
    sock.set_reuse_port(true).expect("reuseport");
    sock.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, mdns_port).into())
        .expect("bind sock");
    sock.set_multicast_loop_v4(true).expect("multicast loop");
    let udp: UdpSocket = sock.into();
    for adapter in netif::adapters() {
        let _ = udp.join_multicast_v4(&mdns::MDNS_ADDR, &adapter.ip);
    }
    let _ = udp.join_multicast_v4(&mdns::MDNS_ADDR, &Ipv4Addr::LOCALHOST);
    udp.set_read_timeout(Some(Duration::from_millis(200)))
        .expect("set read timeout");

    let mut d = DaemonGuard::start(DaemonOptions {
        mdns: true,
        mdns_port: Some(mdns_port),
        ..DaemonOptions::default()
    });
    let dev_id = d.device_id.clone();

    end(&mut d);

    let mut buf = [0u8; 4096];
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_goodbye = false;
    while Instant::now() < deadline {
        match udp.recv_from(&mut buf) {
            Ok((n, _)) => {
                if mdns::is_goodbye_for(&buf[..n], &dev_id) {
                    saw_goodbye = true;
                    break;
                }
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(e) => panic!("unexpected recv error: {e}"),
        }
    }
    assert!(
        saw_goodbye,
        "expected mDNS TTL 0 goodbye packet for {dev_id}\n--- stderr ---\n{}",
        d.stderr_text()
    );
}
