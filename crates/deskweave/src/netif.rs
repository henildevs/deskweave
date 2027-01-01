// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: shared/lanaddrs.js, linux/discovery.js

use std::cell::RefCell;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener};

use socket2::{Domain, Socket, Type};

/// Waits for connections on this port, or on any free one with 0.
#[cfg(not(windows))]
pub fn listen(port: u16) -> io::Result<TcpListener> {
    TcpListener::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port))
}

/// On Windows another program could take over the port, if this one does not say no.
#[cfg(windows)]
pub fn listen(port: u16) -> io::Result<TcpListener> {
    use socket2::Protocol;
    let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
    socket.set_exclusive_address(true)?;
    socket.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port).into())?;
    socket.listen(128)?;
    Ok(socket.into())
}

/// Whether this computer does not have the address any more. The system is asked, because our list of
/// adapters leaves some out and can be empty after an error.
pub fn is_lost(ours: SocketAddr) -> bool {
    let try_it = || {
        let socket = Socket::new(Domain::for_address(ours), Type::STREAM, None)?;
        let mut any_port = ours;
        any_port.set_port(0);
        socket.bind(&any_port.into())
    };
    try_it().is_err_and(|e: io::Error| e.kind() == io::ErrorKind::AddrNotAvailable)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adapter {
    pub name: String,
    pub ip: Ipv4Addr,
    pub prefix: u8,
    pub broadcast: Ipv4Addr,
}

impl Adapter {
    /// Is this address in the adapter's own network?
    pub fn reaches(&self, ip: Ipv4Addr) -> bool {
        let same = (self.ip.to_bits() ^ ip.to_bits()).leading_zeros();
        same >= u32::from(self.prefix)
    }
}

/// Returns true if the adapter name belongs to a virtual, container, VM, or VPN interface.
pub fn is_virtual(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    const CONTAINS: &[&str] = &[
        "docker",
        "vethernet",
        "virbr",
        "vmnet",
        "virtualbox",
        "vbox",
        "tailscale",
        "wsl",
        "hyper-v",
    ];
    const PREFIXES: &[&str] = &["br-", "veth", "zt", "utun", "tun", "tap"];
    CONTAINS.iter().any(|p| lower.contains(p)) || PREFIXES.iter().any(|p| lower.starts_with(p))
}

/// Returns true for RFC 1918 private IPv4 addresses (`10/8`, `172.16/12`, `192.168/16`).
pub fn is_private(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168)
}

/// Returns true for usable RFC 3927 link-local addresses (`169.254.1.0` to `169.254.254.255`).
pub fn is_usable_link_local(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    a == 169 && b == 254 && (1..=254).contains(&c)
}

/// Whether `ip` can only be that of a device near us, or of this computer.
pub fn is_local(ip: Ipv4Addr) -> bool {
    is_private(ip) || is_usable_link_local(ip) || ip.is_loopback()
}

/// Computes the directed broadcast address for an IPv4 address and prefix length.
/// Returns `None` for `/31` and `/32` point-to-point/host prefixes.
pub fn broadcast_of(ip: Ipv4Addr, prefix: u8) -> Option<Ipv4Addr> {
    if prefix >= 31 {
        return None;
    }
    let mask = if prefix == 0 {
        0u32
    } else {
        !0u32 << (32 - prefix)
    };
    Some(Ipv4Addr::from(u32::from(ip) | !mask))
}

fn filter_adapters(raw: Vec<(String, Ipv4Addr, u8, Option<Ipv4Addr>)>) -> Vec<Adapter> {
    let mut private = Vec::new();
    let mut link_local = Vec::new();
    let mut seen = Vec::new();

    for (name, ip, prefix, raw_broadcast) in raw {
        if ip.is_loopback() || is_virtual(&name) {
            continue;
        }
        let priv_addr = is_private(ip);
        let ll_addr = is_usable_link_local(ip);
        if !priv_addr && !ll_addr {
            continue;
        }
        if seen.contains(&ip) {
            continue;
        }
        seen.push(ip);

        let broadcast = if prefix >= 31 {
            Ipv4Addr::UNSPECIFIED
        } else {
            raw_broadcast
                .filter(|b| !b.is_unspecified() && *b != ip)
                .or_else(|| broadcast_of(ip, prefix))
                .unwrap_or(Ipv4Addr::UNSPECIFIED)
        };

        let adapter = Adapter {
            name,
            ip,
            prefix,
            broadcast,
        };
        if priv_addr {
            private.push(adapter);
        } else {
            link_local.push(adapter);
        }
    }

    private.extend(link_local);
    private
}

/// Whether one of these adapters has the address.
pub fn is_ours(adapters: &RefCell<Vec<Adapter>>, ip: Ipv4Addr) -> bool {
    adapters.borrow().iter().any(|a| a.ip == ip)
}

/// Returns real, non-loopback IPv4 adapters: private addresses first, then usable link-local.
pub fn adapters() -> Vec<Adapter> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let raw = ifaces
        .into_iter()
        .filter_map(|iface| match iface.addr {
            if_addrs::IfAddr::V4(v4) if !iface.is_loopback() => {
                Some((iface.name, v4.ip, v4.prefixlen, v4.broadcast))
            }
            _ => None,
        })
        .collect();
    filter_adapters(raw)
}

/// Stable sort by rank: 0 = default route adapter, 1 = wired (`en*`, `eth*`), 2 = other.
pub fn rank(mut adapters: Vec<Adapter>, default_iface: Option<&str>) -> Vec<Adapter> {
    let def = default_iface.filter(|s| !s.is_empty());
    let rank = |a: &Adapter| {
        if def == Some(a.name.as_str()) {
            0
        } else if a.name.starts_with("en") || a.name.starts_with("eth") {
            1
        } else {
            2
        }
    };
    // By hand, because `sort_by_key` of these few is 6 KB of program.
    let mut ranked = Vec::with_capacity(adapters.len());
    for turn in 0..=2 {
        ranked.extend(adapters.extract_if(.., |a| rank(a) == turn));
    }
    ranked
}

/// Parses `/proc/net/route` contents and returns the default IPv4 route interface with lowest metric.
pub fn parse_default_iface(text: &str) -> Option<String> {
    let mut best: Option<(String, u64)> = None;
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 8 || f[1] != "00000000" || f[7] != "00000000" {
            continue;
        }
        let flags = u32::from_str_radix(f[3], 16).unwrap_or(0);
        if flags & 1 == 0 {
            continue;
        }
        let metric = f[6].parse::<u64>().unwrap_or(0);
        if best.as_ref().is_none_or(|(_, m)| metric < *m) {
            best = Some((f[0].to_owned(), metric));
        }
    }
    best.map(|(name, _)| name)
}

/// Returns the default route interface on Linux, or `None` on other platforms.
pub fn default_iface() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/net/route").ok()?;
        parse_default_iface(&text)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(name: &str, ip: &str, prefix: u8) -> (String, Ipv4Addr, u8, Option<Ipv4Addr>) {
        (name.to_owned(), ip.parse().expect("valid ip"), prefix, None)
    }

    fn ips(list: &[Adapter]) -> Vec<String> {
        list.iter().map(|a| a.ip.to_string()).collect()
    }

    #[test]
    fn is_virtual_matches_all_patterns_both_cases() {
        let virtual_names = [
            "docker0",
            "Docker0",
            "br-ac22b87a249c",
            "BR-AC22B87A249C",
            "veth12",
            "VETH12",
            "vEthernet (WSL)",
            "VETHERNET (WSL)",
            "virbr0",
            "VIRBR0",
            "vmnet8",
            "VMNET8",
            "VirtualBox Host-Only",
            "VIRTUALBOX HOST-ONLY",
            "vboxnet0",
            "VBOXNET0",
            "tailscale0",
            "TAILSCALE0",
            "zt0",
            "ZT0",
            "utun3",
            "UTUN3",
            "tun0",
            "TUN0",
            "tap0",
            "TAP0",
            "wsl0",
            "WSL0",
            "hyper-v0",
            "HYPER-V0",
        ];
        for name in virtual_names {
            assert!(is_virtual(name), "expected {name} to be virtual");
        }
        for name in ["wlp0s20f3", "en0", "eth0", "enp7s0", "wlan0"] {
            assert!(!is_virtual(name), "expected {name} not to be virtual");
        }
    }

    // Port of TwinDesk shared/test/lanaddrs.js @ 1004343
    #[test]
    fn lanaddrs_ported_cases() {
        // Real adapters, private first, then link-local, no virtual ones, loopback ignored, IPv6 ignored (filtered before filter_adapters)
        let res = filter_adapters(vec![
            mk("lo", "127.0.0.1", 8),
            mk("Wi-Fi", "192.168.100.15", 24),
            mk("vEthernet (WSL (Hyper-V firewall))", "172.30.80.1", 20),
            mk("docker0", "172.17.0.1", 16),
            mk("Tailscale", "100.127.208.104", 32),
            mk("eth0", "10.15.49.221", 24),
            mk("eth0", "169.254.10.2", 16),
        ]);
        assert_eq!(
            ips(&res),
            vec!["192.168.100.15", "10.15.49.221", "169.254.10.2"]
        );

        // Private range edges
        assert!(is_private("10.0.0.1".parse().expect("ip")));
        assert!(is_private("172.16.0.1".parse().expect("ip")));
        assert!(is_private("172.31.255.1".parse().expect("ip")));
        assert!(!is_private("172.32.0.1".parse().expect("ip")));
        assert!(!is_private("172.15.255.255".parse().expect("ip")));
        assert!(is_private("192.168.1.1".parse().expect("ip")));
        assert!(!is_private("8.8.8.8".parse().expect("ip")));

        // RFC 3927 usable link-local edges
        assert!(is_usable_link_local("169.254.1.0".parse().expect("ip")));
        assert!(is_usable_link_local("169.254.254.255".parse().expect("ip")));
        assert!(!is_usable_link_local("169.254.0.5".parse().expect("ip")));
        assert!(!is_usable_link_local("169.254.255.1".parse().expect("ip")));
        assert!(!is_usable_link_local("10.0.0.1".parse().expect("ip")));

        // Link-local never comes before private
        let res = filter_adapters(vec![
            mk("eth0", "169.254.7.7", 16),
            mk("en0", "10.0.0.1", 8),
            mk("en0", "10.0.0.2", 8),
            mk("en0", "10.0.0.3", 8),
        ]);
        assert_eq!(
            ips(&res),
            vec!["10.0.0.1", "10.0.0.2", "10.0.0.3", "169.254.7.7"]
        );

        // Only link-local: usable one kept, reserved one dropped
        let res = filter_adapters(vec![
            mk("eth0", "169.254.7.7", 16),
            mk("eth0", "169.254.0.9", 16),
        ]);
        assert_eq!(ips(&res), vec!["169.254.7.7"]);

        // No duplicates
        let res = filter_adapters(vec![mk("eth0", "10.0.0.1", 24), mk("eth1", "10.0.0.1", 24)]);
        assert_eq!(ips(&res), vec!["10.0.0.1"]);

        // More than 3 are kept (Deskweave does not cap at 3)
        let res = filter_adapters(vec![
            mk("a", "10.0.0.1", 24),
            mk("a", "10.0.0.2", 24),
            mk("a", "10.0.0.3", 24),
            mk("a", "10.0.0.4", 24),
        ]);
        assert_eq!(res.len(), 4);

        // adapters() on this host never panics
        let _ = adapters();
    }

    // Port of TwinDesk shared/test/linux-iface-rank.js @ 1004343 (ordering cases)
    #[test]
    fn linux_iface_rank_ported_cases() {
        const ROUTE: &str = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
wlan0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0
wlan0\t0001A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0
enp7s0\t004DA8C0\t00000000\t0001\t0\t0\t900\t00FFFFFF\t0\t0\t0
";
        assert_eq!(parse_default_iface(ROUTE).as_deref(), Some("wlan0"));

        let route_lower_metric =
            format!("{ROUTE}enp7s0\t00000000\t01000000\t0003\t0\t0\t50\t00000000\t0\t0\t0\n");
        assert_eq!(
            parse_default_iface(&route_lower_metric).as_deref(),
            Some("enp7s0")
        );

        assert_eq!(parse_default_iface("Iface\tDestination\n"), None);

        // Down default route (flags missing RTF_UP bit 1) is ignored
        let down_route = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n\
                          eth0\t00000000\t01000000\t0002\t0\t0\t10\t00000000\n";
        assert_eq!(parse_default_iface(down_route), None);

        let list = vec![
            Adapter {
                name: "enp7s0".to_owned(),
                ip: "192.168.77.1".parse().expect("ip"),
                prefix: 24,
                broadcast: "192.168.77.255".parse().expect("ip"),
            },
            Adapter {
                name: "wlan0".to_owned(),
                ip: "192.168.1.103".parse().expect("ip"),
                prefix: 24,
                broadcast: "192.168.1.255".parse().expect("ip"),
            },
            Adapter {
                name: "wwan0".to_owned(),
                ip: "10.0.0.5".parse().expect("ip"),
                prefix: 24,
                broadcast: "10.0.0.255".parse().expect("ip"),
            },
        ];

        // Default route wins over wired
        let def = parse_default_iface(ROUTE);
        assert_eq!(
            ips(&rank(list.clone(), def.as_deref())),
            vec!["192.168.1.103", "192.168.77.1", "10.0.0.5"]
        );

        // Without default route: wired first, then others (stable)
        assert_eq!(
            ips(&rank(list, None)),
            vec!["192.168.77.1", "192.168.1.103", "10.0.0.5"]
        );
    }

    #[test]
    fn broadcast_of_prefixes() {
        assert_eq!(
            broadcast_of("192.168.1.10".parse().expect("ip"), 24),
            Some("192.168.1.255".parse().expect("ip"))
        );
        assert_eq!(
            broadcast_of("172.16.4.5".parse().expect("ip"), 16),
            Some("172.16.255.255".parse().expect("ip"))
        );
        assert_eq!(
            broadcast_of("10.0.0.5".parse().expect("ip"), 30),
            Some("10.0.0.7".parse().expect("ip"))
        );
        assert_eq!(broadcast_of("10.0.0.1".parse().expect("ip"), 31), None);
        assert_eq!(broadcast_of("10.0.0.1".parse().expect("ip"), 32), None);

        // Unspecified or self-IP raw broadcast falls back to computed subnet broadcast.
        let ip: Ipv4Addr = "10.77.0.1".parse().expect("ip");
        let computed: Ipv4Addr = "10.77.0.255".parse().expect("ip");
        let res = filter_adapters(vec![(
            "dw0".to_owned(),
            ip,
            24,
            Some(Ipv4Addr::UNSPECIFIED),
        )]);
        assert_eq!(res[0].broadcast, computed);
        let res = filter_adapters(vec![("dw0".to_owned(), ip, 24, Some(ip))]);
        assert_eq!(res[0].broadcast, computed);
    }
}
