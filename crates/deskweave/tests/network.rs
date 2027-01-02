// SPDX-License-Identifier: GPL-3.0-only

#![cfg(feature = "mdns")]

mod common;

use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use common::peer::{RawLinkPeer, make_cert_with_cn};
#[cfg(target_os = "linux")]
use common::watcher::Watcher;
use common::{DaemonGuard, DaemonOptions, free_udp_port};
use deskweave::{mdns, netif};
use serde_json::Value;
#[cfg(target_os = "linux")]
use serde_json::json;
use socket2::{Domain, Protocol, Socket, Type};

/// Held by a test that changes this computer's addresses, and by those that depend on them.
static ADDRESSES: Mutex<()> = Mutex::new(());

/// With `output`, so that no program that starts holds a port that another test has just tried.
#[cfg(unix)]
fn sudo(line: &str) -> std::process::Output {
    common::output(std::process::Command::new("sudo").args(line.split(' ')))
}

/// Gives what it said.
#[cfg(unix)]
fn done(line: &str) -> String {
    let output = sudo(line);
    assert!(output.status.success(), "{line}: {output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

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

    // They may connect over an address that another test adds. When it is taken away, they count as not connected.
    let _addresses = ADDRESSES.lock().unwrap_or_else(PoisonError::into_inner);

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
        if common::are_connected(&a, &b) {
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
            sudo("ip link del dw0");
        }
    }

    // Two phones paired earlier: one was last seen in the network that comes up, one elsewhere.
    let tmp = DaemonGuard::new_temp();
    for address in [[10, 77, 0, 7], [10, 78, 0, 7]] {
        common::save_phone(&tmp, address.into());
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
    for line in [
        "ip link add dw0 type dummy",
        "ip addr add 10.77.0.1/24 dev dw0",
        "ip link set dw0 up",
    ] {
        done(line);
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
    let is_connected = || d.is_connected(&other.device_id);
    let logged = |text: &str| d.stderr_text().matches(text).count();
    let address = |what: &str, address: &str| {
        done(&format!("ip addr {what} {address} dev dw0"));
    };
    // The daemon waits up to 3 s and then 11 s.
    let limit = 3 * common::WAIT_TIMEOUT;
    common::wait_for("a call to the phone in that network", limit, || {
        logged("outgoing TCP connect to 10.77.0.7:") > 0
    });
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
    common::wait_until("a look at that", || logged("network changed") > changes + 1);
    assert!(is_connected());
    assert_eq!(logged("disconnected"), 0, "it was a short break");

    // Away at both looks, but back in between, as in a bad Wi-Fi.
    for (what, seconds) in [("del", 6), ("add", 4), ("del", 6), ("add", 1)] {
        address(what, "10.77.0.1/24");
        std::thread::sleep(Duration::from_secs(seconds));
    }
    assert!(is_connected());
    assert_eq!(logged("disconnected"), 0, "it was not away all the time");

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
    assert_eq!(logged("outgoing TCP connect to 10.78.0.7:"), 0);

    for line in d.stderr_text().lines() {
        if line.contains("network changed") || line.contains("10.77.0.255:1716") {
            println!("ran: {line}");
        }
    }
}

/// Also when a test fails.
#[cfg(target_os = "linux")]
struct Cleanup<F: Fn()>(F);
#[cfg(target_os = "linux")]
impl<F: Fn()> Drop for Cleanup<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

/// Docker and VPNs come and go, and the router renews our address, often each half hour. Nobody must hear of that, least of
/// all a phone that sleeps.
#[cfg(target_os = "linux")]
#[test]
fn a_network_of_containers_sends_nothing_to_a_phone() {
    if std::env::var("DESKWEAVE_TEST_NETCHANGE").as_deref() != Ok("1") {
        println!("skipped: set DESKWEAVE_TEST_NETCHANGE=1");
        return;
    }
    let _addresses = ADDRESSES.lock().unwrap_or_else(PoisonError::into_inner);
    const PHONE: &str = "00000000000000000000000000000078";
    // An adapter of ours, which is there from the start.
    let _cleanup = Cleanup(|| {
        sudo("ip link del dw4");
    });
    done("ip link add dw4 type dummy");
    done("ip addr add 10.74.0.1/24 dev dw4");
    done("ip link set dw4 up");
    let d = DaemonGuard::start(DaemonOptions {
        hears_network: true,
        ..DaemonOptions::default()
    });
    let cert = make_cert_with_cn(PHONE);
    let phone = RawLinkPeer::connect(&d, PHONE, "Phone", common::capabilities(), cert);
    d.wait_for_link(PHONE);
    let address = phone.below.local_addr().expect("address");
    let port = address.as_socket().expect("an address").port();
    // It only counts.
    let rule = format!("INPUT -i lo -p tcp --dport {port}");
    done(&format!("iptables -I {rule}"));
    let packets = || {
        let rules = done("iptables -nvxL INPUT");
        let ours = rules
            .lines()
            .find(|line| line.contains(&format!("dpt:{port}")));
        let count = ours.and_then(|line| line.split_whitespace().next()?.parse::<u64>().ok());
        count.expect("a count")
    };
    let come_and_go = |name: &str, times| {
        for _ in 0..times {
            done(&format!("ip link add {name} type dummy"));
            done(&format!("ip addr add 10.75.0.1/24 dev {name}"));
            done(&format!("ip link set {name} up"));
            std::thread::sleep(Duration::from_secs(3));
            done(&format!("ip link del {name}"));
            std::thread::sleep(Duration::from_secs(3));
        }
    };
    let looks = || {
        d.stderr_text()
            .matches("did not change adapter set")
            .count()
    };
    std::thread::sleep(Duration::from_secs(3));
    let before = packets();
    come_and_go("docker7", 2);
    let seen = looks();
    done("ip addr change 10.74.0.1/24 dev dw4 valid_lft 3600 preferred_lft 3600");
    common::wait_until("a look at the renewed address", || looks() > seen);
    std::thread::sleep(Duration::from_secs(2));
    let after = packets();
    // So that this count can fail.
    come_and_go("dw3", 1);
    let with_ours = packets();
    // It asks once, and then as rarely as always. With the short time still set it would ask every 10 s.
    std::thread::sleep(Duration::from_secs(22));
    let later = packets() - with_ours;
    done(&format!("iptables -D {rule}"));
    assert!(seen >= 2, "{seen} looks");
    assert_eq!(after, before);
    assert!(with_ours > after);
    assert!(later <= 1, "{later} packets later");
    println!("ran: {} packets for a network of ours", with_ours - after);
}

/// The other side gave the link up while nothing could pass, and this one did not notice. Without a question it would
/// believe in it for 30 s more.
#[cfg(target_os = "linux")]
#[test]
fn a_change_of_the_network_ends_a_link_that_the_other_side_has_given_up() {
    if std::env::var("DESKWEAVE_TEST_NETCHANGE").as_deref() != Ok("1") {
        println!("skipped: set DESKWEAVE_TEST_NETCHANGE=1");
        return;
    }
    let _addresses = ADDRESSES.lock().unwrap_or_else(PoisonError::into_inner);
    const PHONE: &str = "00000000000000000000000000000077";

    let d = DaemonGuard::start(DaemonOptions {
        hears_network: true,
        ..DaemonOptions::default()
    });
    let cert = make_cert_with_cn(PHONE);
    let mut phone = RawLinkPeer::connect(&d, PHONE, "Phone", common::capabilities(), cert);
    d.wait_for_link(PHONE);

    let port = phone.below.local_addr().expect("address");
    let port = port.as_socket().expect("an address").port();
    // Else our last packet still waits for its answer, and brings the no when it comes again.
    std::thread::sleep(Duration::from_millis(500));
    let rule = format!("INPUT -i lo -p tcp --sport {port} -j DROP");
    let _cleanup = Cleanup(|| {
        sudo("ip link del dw1");
        sudo(&format!("iptables -D {rule}"));
    });
    done(&format!("iptables -I {rule}"));
    // It says its end only once.
    phone
        .below
        .set_linger(Some(Duration::ZERO))
        .expect("linger");
    phone.hang_up();
    drop(phone);
    done(&format!("iptables -D {rule}"));
    let is_connected = || d.stderr_text().matches("disconnected").count() == 0;
    std::thread::sleep(Duration::from_secs(2));
    assert!(is_connected(), "it cannot know that yet");

    let begin = Instant::now();
    for line in [
        "link add dw1 type dummy",
        "addr add 10.76.0.1/24 dev dw1",
        "link set dw1 up",
    ] {
        done(&format!("ip {line}"));
    }
    common::wait_for("the end of the link", Duration::from_secs(12), || {
        !is_connected()
    });
    println!("ran: the link ended after {:?}", begin.elapsed());
}

#[cfg(target_os = "linux")]
#[test]
fn a_link_without_its_address_waits_unless_another_one_comes() {
    if std::env::var("DESKWEAVE_TEST_NETCHANGE").as_deref() != Ok("1") {
        println!("skipped: set DESKWEAVE_TEST_NETCHANGE=1");
        return;
    }
    let _addresses = ADDRESSES.lock().unwrap_or_else(PoisonError::into_inner);
    const PHONE: &str = "00000000000000000000000000000078";

    let _links = Cleanup(|| {
        sudo("ip link del dw2");
        sudo("ip link del dw3");
    });
    for line in [
        "link add dw2 type dummy",
        "link add dw3 type dummy",
        "addr add 10.79.0.1/24 dev dw2",
        "addr add 10.80.0.1/24 dev dw3",
        "link set dw2 up",
        "link set dw3 up",
    ] {
        done(&format!("ip {line}"));
    }
    let mut d = DaemonGuard::start(DaemonOptions {
        discovery_targets_unset: true,
        hears_network: true,
        ..DaemonOptions::default()
    });
    d.address = [10, 79, 0, 1].into();
    let cert = make_cert_with_cn(PHONE);
    let _phone = RawLinkPeer::connect(&d, PHONE, "Phone", common::capabilities(), cert);
    d.wait_for_link(PHONE);

    let is_connected = || d.stderr_text().matches("disconnected").count() == 0;
    done("ip addr del 10.79.0.1/24 dev dw2");
    std::thread::sleep(Duration::from_secs(4));
    assert!(is_connected(), "the address may come back");
    done("ip addr add 10.81.0.1/24 dev dw2");
    common::wait_for("the end of the link", Duration::from_secs(5), || {
        !is_connected()
    });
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
            sudo("ifconfig lo0 -alias 10.77.0.1");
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
    done("ifconfig lo0 alias 10.77.0.1/32");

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
