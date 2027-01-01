// SPDX-License-Identifier: GPL-3.0-only
// Derived from KDE Connect (GPL-2.0-only OR GPL-3.0-only OR LicenseRef-KDE-Accepted-GPL) @ bf3a4a0f: core/backends/lan/lanlinkprovider.cpp
// SPDX-FileCopyrightText: 2013 Albert Vaca <albertvaka@gmail.com>

use std::cell::RefCell;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::rc::Rc;
use std::time::Instant;

use log::{debug, info, warn};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;

use crate::link::{self, LinkContext};
use crate::netif::{self, Adapter};
use crate::packet::{self, Packet};

pub fn parse_announce_to(entries: &[String]) -> Vec<SocketAddrV4> {
    let mut out = Vec::new();
    for raw in entries {
        let trimmed = raw.trim();
        if let Ok(addr) = trimmed.parse::<SocketAddrV4>() {
            out.push(addr);
        } else if let Ok(ip) = trimmed.parse::<Ipv4Addr>() {
            out.push(SocketAddrV4::new(ip, packet::UDP_PORT));
        } else {
            warn!("ignoring invalid announceTo entry: {trimmed}");
        }
    }
    out
}

/// Whether a paired device can be called at its last address. Outside of the networks we are in now
/// that would tell a stranger who we are, unless the user has named the address.
pub fn is_near(adapters: &[Adapter], extra: &[SocketAddrV4], ip: Ipv4Addr) -> bool {
    adapters.iter().any(|a| a.reaches(ip)) || extra.iter().any(|a| *a.ip() == ip)
}

/// `last_seen`: where the paired devices were last. A phone whose screen is off does not hear
/// broadcasts, but it hears what is sent to it alone.
pub fn announce_targets(
    adapters: &[Adapter],
    extra: &[SocketAddrV4],
    last_seen: impl Iterator<Item = Ipv4Addr>,
) -> Vec<SocketAddrV4> {
    let mut out = Vec::new();
    let mut push_unique = |addr: SocketAddrV4| {
        if !out.contains(&addr) {
            out.push(addr);
        }
    };

    push_unique(SocketAddrV4::new(Ipv4Addr::BROADCAST, packet::UDP_PORT));
    for adapter in adapters {
        if adapter.prefix < 31 && adapter.broadcast != Ipv4Addr::UNSPECIFIED {
            push_unique(SocketAddrV4::new(adapter.broadcast, packet::UDP_PORT));
        }
    }
    for &addr in extra {
        push_unique(addr);
    }
    for ip in last_seen {
        if is_near(adapters, &[], ip) {
            push_unique(SocketAddrV4::new(ip, packet::UDP_PORT));
        }
    }
    out
}

pub fn bind_listen_socket(port: u16) -> io::Result<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_reuse_address(true)?;
    #[cfg(unix)]
    sock.set_reuse_port(true)?;
    sock.set_broadcast(true)?;
    sock.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port).into())?;
    sock.set_nonblocking(true)?;
    UdpSocket::from_std(sock.into())
}

pub fn bind_send_only_socket() -> io::Result<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_broadcast(true)?;
    sock.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0).into())?;
    sock.set_nonblocking(true)?;
    UdpSocket::from_std(sock.into())
}

pub async fn announce(
    socket: &UdpSocket,
    ctx: &LinkContext,
    tcp_port: u16,
    targets: &[SocketAddr],
) -> usize {
    let pkt =
        Packet::udp_announcement(&ctx.identity.device_id, &ctx.identity.device_name, tcp_port);
    let payload = packet::encode(&pkt);
    for &target in targets {
        if let Err(e) = socket.send_to(&payload, target).await {
            debug!("failed to send UDP announcement to {target}: {e}");
        }
    }
    info!("announced to {} address(es)", targets.len());
    debug!("announce targets: {targets:?}");
    targets.len()
}

/// Where our ID begins in an announcement of ours.
const OUR_ID: usize =
    r#"{"id":1700000000000,"type":"kdeconnect.identity","body":{"deviceId":""#.len();

/// Whether this is our own announcement, which comes back to us. Another Weave can have our address, too: in another account of
/// this computer. It looks at one place only, which costs less than the limit itself.
fn is_our_own(packet: &[u8], sender: IpAddr, id: &str, adapters: &RefCell<Vec<Adapter>>) -> bool {
    // From loopback something comes only in a test.
    matches!(sender, IpAddr::V4(ip) if ip == Ipv4Addr::LOCALHOST || netif::is_ours(adapters, ip))
        && packet.get(OUR_ID..OUR_ID + id.len()) == Some(id.as_bytes())
}

pub async fn listen_loop(
    socket: Rc<UdpSocket>,
    ctx: Rc<LinkContext>,
    tcp_port: u16,
    adapters: Rc<RefCell<Vec<Adapter>>>,
) {
    let mut buf = vec![0u8; packet::MAX_IDENTITY_LEN + 1];
    loop {
        let (len, sender) = match socket.recv_from(&mut buf).await {
            Ok(v) => v,
            Err(e) => {
                debug!("UDP discovery recv error: {e}");
                continue;
            }
        };

        if len > packet::MAX_IDENTITY_LEN {
            continue;
        }

        let sender_ip = sender.ip().to_canonical();
        if sender_ip.is_loopback() && !ctx.is_test() {
            continue;
        }

        // Before the limit, or what we say ourselves uses up the turn of another one at our address.
        let said = &buf[..len];
        if is_our_own(said, sender_ip, &ctx.identity.device_id, &adapters) {
            continue;
        }

        if ctx
            .registry
            .borrow_mut()
            .udp_ip_limiter
            .limited(sender_ip, Instant::now())
        {
            continue;
        }

        let pkt = match packet::decode(said) {
            Ok(p) => p,
            Err(_) => continue,
        };

        if !pkt.is_valid_udp_announcement() {
            continue;
        }

        let Some(device_id) = pkt.body_str("deviceId").map(str::to_owned) else {
            continue;
        };
        if device_id == ctx.identity.device_id {
            continue;
        }

        let proto = pkt.protocol_version();
        if proto < packet::PROTOCOL_VERSION {
            debug!("ignoring discovery announcement from {device_id} with protocolVersion {proto}");
            continue;
        }

        let Some(peer_tcp_port) = pkt.body_u16("tcpPort") else {
            continue;
        };
        if !(packet::TCP_PORT_MIN..=packet::TCP_PORT_MAX).contains(&peer_tcp_port) && !ctx.is_test()
        {
            continue;
        }

        let is_call_back = pkt.body.contains_key("callBack");
        let connect_addr = SocketAddr::new(sender_ip, peer_tcp_port);
        let Some(slot) = link::may_call(&ctx, sender_ip, &device_id, proto) else {
            continue;
        };
        let reverse_port = if ctx.is_test() {
            sender.port()
        } else {
            packet::UDP_PORT
        };
        let reverse_addr = SocketAddr::new(sender_ip, reverse_port);
        let sock_clone = Rc::clone(&socket);
        let ctx_clone = Rc::clone(&ctx);

        crate::task::spawn(async move {
            if link::call_announced(&ctx_clone, sender_ip, connect_addr, &device_id, proto).await {
                return;
            }
            // Else two devices that both cannot be called would ask each other for ever. KDE
            // Connect answers such a request with one of its own that looks like any announcement.
            let now = Instant::now();
            let often = (ctx_clone.registry.borrow().call_backs).locked(sender_ip, now);
            if !is_call_back && !often {
                (ctx_clone.registry.borrow_mut().call_backs).record(sender_ip, now);
                let pkt = Packet::call_back(
                    &ctx_clone.identity.device_id,
                    &ctx_clone.identity.device_name,
                    tcp_port,
                );
                let payload = packet::encode(&pkt);
                if let Err(e) = sock_clone.send_to(&payload, reverse_addr).await {
                    debug!("failed to send reverse-connection announcement to {reverse_addr}: {e}");
                }
            }
            link::call_again(&ctx_clone, sender_ip, connect_addr, &device_id, proto, slot).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(name: &str, ip: &str, prefix: u8, bc: &str) -> Adapter {
        Adapter {
            name: name.to_owned(),
            ip: ip.parse().expect("ip"),
            prefix,
            broadcast: bc.parse().expect("bc"),
        }
    }

    #[test]
    fn only_what_we_say_ourselves_from_an_address_of_ours_is_our_own() {
        let (ours, other) = ("a".repeat(32), "b".repeat(32));
        let adapters = RefCell::new(vec![
            adapter("eth0", "192.168.1.10", 24, "192.168.1.255"),
            adapter("wlan0", "10.0.0.5", 24, "10.0.0.255"),
        ]);
        let is_own = |packet: Packet, from: &str| {
            let sender = from.parse().expect("ip");
            is_our_own(&packet::encode(&packet), sender, &ours, &adapters)
        };
        let say = |id: &str| Packet::udp_announcement(id, "Ours", 1716);
        for from in ["192.168.1.10", "10.0.0.5", "127.0.0.1"] {
            assert!(is_own(say(&ours), from), "{from}");
            assert!(!is_own(say(&other), from), "{from}");
        }
        for from in ["192.168.1.11", "127.0.0.2", "::1"] {
            assert!(!is_own(say(&ours), from), "{from}");
        }
        let short = is_our_own(b"{}", Ipv4Addr::LOCALHOST.into(), &ours, &adapters);
        assert!(!short);
    }

    #[test]
    fn announce_targets_order_dedup_and_skip_point_to_point() {
        let adapters = vec![
            adapter("eth0", "192.168.1.10", 24, "192.168.1.255"),
            adapter("eth1", "192.168.1.11", 24, "192.168.1.255"),
            adapter("ppp0", "10.9.0.1", 31, "0.0.0.0"),
            adapter("lo0", "10.9.0.2", 32, "0.0.0.0"),
            adapter("wlan0", "10.0.0.5", 24, "10.0.0.255"),
        ];
        let extra = parse_announce_to(&[
            "100.100.1.10".to_owned(),
            "100.64.86.80:1720".to_owned(),
            "10.0.0.255".to_owned(),
            "255.255.255.255:1716".to_owned(),
            "not-an-ip".to_owned(),
            "999.1.1.1:1716".to_owned(),
        ]);
        let last_seen = ["10.0.0.200", "10.0.0.200", "10.0.1.7", "8.8.8.8"];
        let last_seen = last_seen.iter().map(|ip| ip.parse().expect("ip"));
        let targets = announce_targets(&adapters, &extra, last_seen);
        let expected: Vec<SocketAddrV4> = [
            "255.255.255.255:1716",
            "192.168.1.255:1716",
            "10.0.0.255:1716",
            "100.100.1.10:1716",
            "100.64.86.80:1720",
            "10.0.0.200:1716",
        ]
        .into_iter()
        .map(|s| s.parse().expect("valid addr"))
        .collect();
        assert_eq!(targets, expected);

        let near = |ip: &str| is_near(&adapters, &extra, ip.parse().expect("ip"));
        assert!(near("10.0.0.200") && near("100.64.86.80"));
        assert!(!near("10.0.1.7"), "a stranger can have it");
    }
}
