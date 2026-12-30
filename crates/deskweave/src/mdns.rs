// SPDX-License-Identifier: GPL-3.0-only

use std::cell::RefCell;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::rc::Rc;
use std::time::Duration;

use log::{debug, warn};
use simple_dns::rdata::{A, PTR, RData, SRV, TXT};
use simple_dns::{
    CLASS, Name, Packet as DnsPacket, PacketFlag, QCLASS, QTYPE, Question, ResourceRecord, TYPE,
};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tokio::task::JoinHandle;

use crate::link::{self, LinkContext};
use crate::netif::{Adapter, is_local};
use crate::packet;

pub const MDNS_PORT: u16 = 5353;
pub const MDNS_ADDR: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
pub const SERVICE_TYPE: &str = "_kdeconnect._udp.local";
pub const DEFAULT_TTL: u32 = 120;
const REANNOUNCE_DELAY: Duration = Duration::from_secs(1);
const MAX_MDNS_PACKET: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredService {
    pub device_id: String,
    pub protocol: u16,
    pub port: u16,
    pub ip: Ipv4Addr,
}

pub struct MdnsService {
    socket: Rc<UdpSocket>,
    port: u16,
    device_id: String,
    device_name: String,
    device_type: &'static str,
    tcp_port: u16,
    reannounce_task: RefCell<Option<JoinHandle<()>>>,
}

fn instance_name_for(device_id: &str) -> String {
    format!("{device_id}.{SERVICE_TYPE}")
}

fn host_name_for(device_id: &str) -> String {
    format!("{device_id}.local")
}

fn norm_name(name: &Name<'_>) -> String {
    name.to_string().trim_end_matches('.').to_ascii_lowercase()
}

pub fn build_query() -> Vec<u8> {
    let mut pkt = DnsPacket::new_query(0);
    pkt.questions.push(Question::new(
        Name::new_unchecked(SERVICE_TYPE),
        QTYPE::TYPE(TYPE::PTR),
        QCLASS::CLASS(CLASS::IN),
        false,
    ));
    pkt.build_bytes_vec_compressed()
        .expect("mDNS PTR query serialization cannot fail")
}

pub fn build_response(
    device_id: &str,
    device_name: &str,
    device_type: &str,
    tcp_port: u16,
    addrs: &[Ipv4Addr],
    ttl: u32,
) -> Vec<u8> {
    let mut pkt = DnsPacket::new_reply(0);
    pkt.set_flags(PacketFlag::AUTHORITATIVE_ANSWER);

    let instance_str = instance_name_for(device_id);
    let host_str = host_name_for(device_id);

    let service_name = Name::new(SERVICE_TYPE).expect("valid mDNS service name");
    let instance_name = Name::new(&instance_str).expect("valid mDNS instance name");
    let host_name = Name::new(&host_str).expect("valid mDNS host name");

    pkt.answers.push(ResourceRecord::new(
        service_name,
        CLASS::IN,
        ttl,
        RData::PTR(PTR(instance_name.clone())),
    ));

    pkt.answers.push(
        ResourceRecord::new(
            instance_name.clone(),
            CLASS::IN,
            ttl,
            RData::SRV(SRV {
                priority: 0,
                weight: 0,
                port: tcp_port,
                target: host_name.clone(),
            }),
        )
        .with_cache_flush(true),
    );

    let mut txt = TXT::new();
    let proto_str = packet::PROTOCOL_VERSION.to_string();
    let _ = txt.add_attribute("id", Some(device_id.as_bytes()));
    let _ = txt.add_attribute("name", Some(device_name.as_bytes()));
    let _ = txt.add_attribute("type", Some(device_type.as_bytes()));
    let _ = txt.add_attribute("protocol", Some(proto_str.as_bytes()));
    pkt.answers.push(
        ResourceRecord::new(instance_name, CLASS::IN, ttl, RData::TXT(txt)).with_cache_flush(true),
    );

    for &ip in addrs {
        pkt.answers.push(
            ResourceRecord::new(
                host_name.clone(),
                CLASS::IN,
                ttl,
                RData::A(A {
                    address: u32::from(ip),
                }),
            )
            .with_cache_flush(true),
        );
    }

    pkt.build_bytes_vec_compressed()
        .expect("mDNS response serialization cannot fail")
}

pub fn should_answer(data: &[u8], device_id: &str) -> bool {
    let Ok(pkt) = DnsPacket::parse(data) else {
        return false;
    };
    if pkt.has_flags(PacketFlag::RESPONSE) {
        return false;
    }

    let svc = SERVICE_TYPE;
    let inst = instance_name_for(device_id).to_ascii_lowercase();
    let host = host_name_for(device_id).to_ascii_lowercase();

    pkt.questions.iter().any(|q| {
        let name = norm_name(&q.qname);
        match q.qtype {
            QTYPE::TYPE(TYPE::PTR) => name == svc,
            QTYPE::TYPE(TYPE::SRV) | QTYPE::TYPE(TYPE::TXT) => name == inst,
            QTYPE::TYPE(TYPE::A) => name == host,
            QTYPE::ANY => name == svc || name == inst || name == host,
            _ => false,
        }
    })
}

pub fn is_goodbye_for(data: &[u8], device_id: &str) -> bool {
    let Ok(pkt) = DnsPacket::parse(data) else {
        return false;
    };
    if !pkt.has_flags(PacketFlag::RESPONSE) {
        return false;
    }
    let inst = instance_name_for(device_id).to_ascii_lowercase();
    pkt.answers.iter().any(|rr| {
        rr.ttl == 0
            && match &rr.rdata {
                RData::PTR(p) => norm_name(&rr.name) == SERVICE_TYPE && norm_name(&p.0) == inst,
                RData::SRV(_) | RData::TXT(_) => norm_name(&rr.name) == inst,
                _ => false,
            }
    })
}

pub fn parse_discovered(
    data: &[u8],
    src_ip: Ipv4Addr,
    our_device_id: &str,
) -> Vec<DiscoveredService> {
    let Ok(pkt) = DnsPacket::parse(data) else {
        return Vec::new();
    };
    if !pkt.has_flags(PacketFlag::RESPONSE) {
        return Vec::new();
    }

    let all_rrs: Vec<&ResourceRecord<'_>> = pkt
        .answers
        .iter()
        .chain(pkt.additional_records.iter())
        .collect();

    let suffix = format!(".{SERVICE_TYPE}");
    let mut instances: Vec<String> = Vec::new();

    for rr in &all_rrs {
        if rr.ttl == 0 {
            continue;
        }
        match &rr.rdata {
            RData::PTR(ptr) if norm_name(&rr.name) == SERVICE_TYPE => {
                let raw = ptr.0.to_string().trim_end_matches('.').to_owned();
                if !instances.iter().any(|s| s.eq_ignore_ascii_case(&raw)) {
                    instances.push(raw);
                }
            }
            RData::SRV(_) => {
                let raw = rr.name.to_string().trim_end_matches('.').to_owned();
                if raw.to_ascii_lowercase().ends_with(&suffix)
                    && !instances.iter().any(|s| s.eq_ignore_ascii_case(&raw))
                {
                    instances.push(raw);
                }
            }
            _ => {}
        }
    }

    let mut out = Vec::new();
    for inst in instances {
        let inst_lower = inst.to_ascii_lowercase();
        let Some(pos) = inst_lower.len().checked_sub(suffix.len()) else {
            continue;
        };
        if !inst_lower.ends_with(&suffix) {
            continue;
        }
        let device_id = &inst[..pos];
        if !packet::is_valid_device_id(device_id) || device_id == our_device_id {
            continue;
        }

        let Some(srv) = all_rrs.iter().find_map(|rr| match &rr.rdata {
            RData::SRV(srv) if rr.ttl > 0 && norm_name(&rr.name) == inst_lower => Some(srv),
            _ => None,
        }) else {
            continue;
        };
        if srv.port == 0 {
            continue;
        }

        let protocol = all_rrs
            .iter()
            .find_map(|rr| match &rr.rdata {
                RData::TXT(txt) if rr.ttl > 0 && norm_name(&rr.name) == inst_lower => {
                    txt.iter_raw().find_map(|(k, v)| {
                        if k == b"protocol" {
                            v.and_then(|bytes| std::str::from_utf8(bytes).ok())
                                .and_then(|s| s.parse::<u16>().ok())
                        } else {
                            None
                        }
                    })
                }
                _ => None,
            })
            .unwrap_or(0);

        if protocol < packet::PROTOCOL_VERSION {
            continue;
        }

        let target_lower = norm_name(&srv.target);
        // Anybody can write any address here. The one of the sender itself is best, and no other
        // one may be public: a call would tell a stranger who we are.
        let ip = all_rrs
            .iter()
            .filter_map(|rr| match &rr.rdata {
                RData::A(a) if rr.ttl > 0 => {
                    let is_other = norm_name(&rr.name) != target_lower;
                    Some((is_other, Ipv4Addr::from(a.address)))
                }
                _ => None,
            })
            .filter(|&(_, ip)| ip == src_ip || is_local(ip))
            .min_by_key(|&(is_other, ip)| (ip != src_ip, is_other))
            .map_or(src_ip, |(_, ip)| ip);

        out.push(DiscoveredService {
            device_id: device_id.to_owned(),
            protocol,
            port: srv.port,
            ip,
        });
    }

    out
}

fn join_multicast_on_adapters(socket: &UdpSocket, adapters: &[Adapter], test_mode: bool) {
    for adapter in adapters {
        if let Err(e) = socket.join_multicast_v4(MDNS_ADDR, adapter.ip)
            && e.kind() != io::ErrorKind::AddrInUse
        {
            debug!("mDNS join on {} ({}) failed: {e}", adapter.name, adapter.ip);
        }
    }
    if test_mode
        && let Err(e) = socket.join_multicast_v4(MDNS_ADDR, Ipv4Addr::LOCALHOST)
        && e.kind() != io::ErrorKind::AddrInUse
    {
        debug!("mDNS join on loopback failed: {e}");
    }
}

pub fn bind_socket(
    port: u16,
    adapters: &[Adapter],
    test_mode: bool,
) -> io::Result<(UdpSocket, u16)> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_reuse_address(true)?;
    #[cfg(unix)]
    sock.set_reuse_port(true)?;
    sock.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port).into())?;
    sock.set_multicast_ttl_v4(255)?;
    sock.set_multicast_loop_v4(true)?;
    if test_mode && let Err(e) = sock.set_multicast_if_v4(&Ipv4Addr::LOCALHOST) {
        debug!("mDNS set_multicast_if_v4(loopback) failed: {e}");
    }
    sock.set_nonblocking(true)?;
    let std_sock: std::net::UdpSocket = sock.into();
    let local_port = std_sock.local_addr()?.port();
    let udp = UdpSocket::from_std(std_sock)?;
    join_multicast_on_adapters(&udp, adapters, test_mode);
    Ok((udp, local_port))
}

/// Running mDNS: the service and its listening task.
pub struct Mdns {
    svc: Rc<MdnsService>,
    /// `None` when stopped.
    listener: RefCell<Option<JoinHandle<()>>>,
    adapters: Rc<RefCell<Vec<Adapter>>>,
    test_mode: bool,
}

impl Mdns {
    /// `None` if the port cannot be used; the daemon works without mDNS.
    pub async fn start(
        port: u16,
        ctx: &Rc<LinkContext>,
        tcp_port: u16,
        adapters: &Rc<RefCell<Vec<Adapter>>>,
    ) -> Option<Self> {
        let svc = MdnsService::bind(port, ctx, tcp_port, &adapters.borrow())?;
        let listen = Rc::clone(&svc).listen_loop(Rc::clone(ctx), Rc::clone(adapters));
        let mdns = Self {
            svc,
            listener: RefCell::new(Some(crate::task::spawn(listen))),
            adapters: Rc::clone(adapters),
            test_mode: ctx.is_test(),
        };
        mdns.announce().await;
        Some(mdns)
    }

    /// Announces this device on the current network adapters, and looks for others.
    pub async fn announce(&self) {
        if self.listener.borrow().is_none() {
            return;
        }
        let adapters = self.adapters.borrow().clone();
        self.svc
            .startup_announce_and_browse(adapters, self.test_mode)
            .await;
    }

    /// Ends its tasks and tells the network that this device is gone.
    pub async fn stop(&self) {
        let listener = self.listener.take();
        let reannounce = self.svc.reannounce_task.take();
        for task in [listener, reannounce].into_iter().flatten() {
            task.abort();
            let _ = task.await;
        }
        let adapters = self.adapters.borrow().clone();
        self.svc.send_goodbye(&adapters).await;
    }
}

impl MdnsService {
    pub fn bind(
        port: u16,
        ctx: &LinkContext,
        tcp_port: u16,
        adapters: &[Adapter],
    ) -> Option<Rc<Self>> {
        match bind_socket(port, adapters, ctx.is_test()) {
            Ok((socket, local_port)) => Some(Rc::new(Self {
                socket: Rc::new(socket),
                port: local_port,
                device_id: ctx.identity.device_id.clone(),
                device_name: ctx.identity.device_name.clone(),
                device_type: ctx.identity.device_type,
                tcp_port,
                reannounce_task: RefCell::new(None),
            })),
            Err(e) => {
                warn!("mDNS disabled (failed to bind port {port}): {e}");
                None
            }
        }
    }

    pub fn join_adapters(&self, adapters: &[Adapter], test_mode: bool) {
        join_multicast_on_adapters(&self.socket, adapters, test_mode);
    }

    fn target(&self) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(MDNS_ADDR), self.port)
    }

    fn adapter_ips(adapters: &[Adapter]) -> Vec<Ipv4Addr> {
        adapters.iter().map(|a| a.ip).collect()
    }

    pub async fn send_announcement(&self, adapters: &[Adapter], ttl: u32) {
        let ips = Self::adapter_ips(adapters);
        let payload = build_response(
            &self.device_id,
            &self.device_name,
            self.device_type,
            self.tcp_port,
            &ips,
            ttl,
        );
        if let Err(e) = self.socket.send_to(&payload, self.target()).await {
            debug!("mDNS send announcement failed: {e}");
        }
    }

    pub async fn send_query(&self) {
        let payload = build_query();
        if let Err(e) = self.socket.send_to(&payload, self.target()).await {
            debug!("mDNS send query failed: {e}");
        }
    }

    /// Sends our response twice (1 s apart) and sends one PTR query.
    pub async fn startup_announce_and_browse(
        self: &Rc<Self>,
        adapters: Vec<Adapter>,
        test_mode: bool,
    ) {
        if let Some(prev) = self.reannounce_task.borrow_mut().take() {
            prev.abort();
        }
        self.join_adapters(&adapters, test_mode);
        self.send_announcement(&adapters, DEFAULT_TTL).await;
        self.send_query().await;

        let svc = Rc::clone(self);
        let handle = crate::task::spawn(async move {
            tokio::time::sleep(REANNOUNCE_DELAY).await;
            svc.send_announcement(&adapters, DEFAULT_TTL).await;
        });
        *self.reannounce_task.borrow_mut() = Some(handle);
    }

    /// Cancels any pending second announcement and sends a TTL 0 goodbye packet.
    pub async fn send_goodbye(&self, adapters: &[Adapter]) {
        if let Some(prev) = self.reannounce_task.borrow_mut().take() {
            prev.abort();
        }
        self.send_announcement(adapters, 0).await;
    }

    pub async fn listen_loop(
        self: Rc<Self>,
        ctx: Rc<LinkContext>,
        adapters_ref: Rc<RefCell<Vec<Adapter>>>,
    ) {
        let mut buf = vec![0u8; MAX_MDNS_PACKET];
        loop {
            let (len, sender) = match self.socket.recv_from(&mut buf).await {
                Ok(v) => v,
                Err(e) => {
                    debug!("mDNS recv error: {e}");
                    continue;
                }
            };
            let data = &buf[..len];
            let src_ip = match sender.ip().to_canonical() {
                IpAddr::V4(v4) => v4,
                IpAddr::V6(_) => continue,
            };

            let is_ours =
                src_ip.is_loopback() || adapters_ref.borrow().iter().any(|a| a.ip == src_ip);

            if (!is_ours || ctx.is_test()) && should_answer(data, &self.device_id) {
                let ips = Self::adapter_ips(&adapters_ref.borrow());
                let resp = build_response(
                    &self.device_id,
                    &self.device_name,
                    self.device_type,
                    self.tcp_port,
                    &ips,
                    DEFAULT_TTL,
                );
                if let Err(e) = self.socket.send_to(&resp, self.target()).await {
                    debug!("mDNS reply send failed: {e}");
                }
                continue;
            }

            let found = parse_discovered(data, src_ip, &self.device_id);
            for svc in found {
                if svc.ip.is_loopback() && !ctx.is_test() {
                    continue;
                }
                if !(packet::TCP_PORT_MIN..=packet::TCP_PORT_MAX).contains(&svc.port)
                    && !ctx.is_test()
                {
                    continue;
                }
                let connect_addr = SocketAddr::new(IpAddr::V4(svc.ip), svc.port);
                let (sender_ip, dev_id, proto) = (src_ip.into(), svc.device_id, svc.protocol);
                let Some(slot) = link::may_call(&ctx, sender_ip, &dev_id, proto) else {
                    continue;
                };
                let ctx_clone = Rc::clone(&ctx);
                crate::task::spawn(async move {
                    if !link::call_announced(&ctx_clone, sender_ip, connect_addr, &dev_id, proto)
                        .await
                    {
                        link::call_again(&ctx_clone, sender_ip, connect_addr, &dev_id, proto, slot)
                            .await;
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEV_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const DEV_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn response_encodes_all_records_and_round_trips() {
        let addrs = vec![
            "192.168.1.10".parse().expect("ip"),
            "10.0.0.5".parse().expect("ip"),
        ];
        let bytes = build_response(DEV_A, "Alpha", "desktop", 1716, &addrs, DEFAULT_TTL);
        let pkt = DnsPacket::parse(&bytes).expect("parse response");
        assert!(pkt.has_flags(PacketFlag::RESPONSE));

        let inst = instance_name_for(DEV_A);
        let host = host_name_for(DEV_A);

        // PTR
        let ptr = pkt
            .answers
            .iter()
            .find(|rr| matches!(rr.rdata, RData::PTR(_)))
            .expect("PTR record");
        assert_eq!(norm_name(&ptr.name), SERVICE_TYPE);
        assert_eq!(ptr.ttl, DEFAULT_TTL);
        assert!(!ptr.cache_flush);
        match &ptr.rdata {
            RData::PTR(p) => assert_eq!(norm_name(&p.0), inst),
            _ => panic!("expected PTR"),
        }

        // SRV
        let srv = pkt
            .answers
            .iter()
            .find(|rr| matches!(rr.rdata, RData::SRV(_)))
            .expect("SRV record");
        assert_eq!(norm_name(&srv.name), inst);
        assert_eq!(srv.ttl, DEFAULT_TTL);
        assert!(srv.cache_flush);
        match &srv.rdata {
            RData::SRV(s) => {
                assert_eq!(s.priority, 0);
                assert_eq!(s.weight, 0);
                assert_eq!(s.port, 1716);
                assert_eq!(norm_name(&s.target), host);
            }
            _ => panic!("expected SRV"),
        }

        // TXT
        let txt = pkt
            .answers
            .iter()
            .find(|rr| matches!(rr.rdata, RData::TXT(_)))
            .expect("TXT record");
        assert_eq!(norm_name(&txt.name), inst);
        assert_eq!(txt.ttl, DEFAULT_TTL);
        assert!(txt.cache_flush);
        match &txt.rdata {
            RData::TXT(t) => {
                let attrs: Vec<(String, String)> = t
                    .iter_raw()
                    .map(|(k, v)| {
                        (
                            String::from_utf8_lossy(k).into_owned(),
                            v.map(|b| String::from_utf8_lossy(b).into_owned())
                                .unwrap_or_default(),
                        )
                    })
                    .collect();
                assert_eq!(
                    attrs,
                    vec![
                        ("id".to_owned(), DEV_A.to_owned()),
                        ("name".to_owned(), "Alpha".to_owned()),
                        ("type".to_owned(), "desktop".to_owned()),
                        ("protocol".to_owned(), "8".to_owned()),
                    ]
                );
            }
            _ => panic!("expected TXT"),
        }

        // A records (both adapters)
        let a_ips: Vec<Ipv4Addr> = pkt
            .answers
            .iter()
            .filter_map(|rr| match &rr.rdata {
                RData::A(a) => {
                    assert_eq!(norm_name(&rr.name), host);
                    assert_eq!(rr.ttl, DEFAULT_TTL);
                    assert!(rr.cache_flush);
                    Some(Ipv4Addr::from(a.address))
                }
                _ => None,
            })
            .collect();
        assert_eq!(a_ips, addrs);
    }

    #[test]
    fn should_answer_matching_and_unrelated_queries() {
        let q = build_query();
        assert!(should_answer(&q, DEV_A));

        let mut other = DnsPacket::new_query(0);
        other.questions.push(Question::new(
            Name::new_unchecked("_http._tcp.local"),
            QTYPE::TYPE(TYPE::PTR),
            QCLASS::CLASS(CLASS::IN),
            false,
        ));
        assert!(!should_answer(
            &other.build_bytes_vec_compressed().expect("encode"),
            DEV_A
        ));

        // Never answer a response
        let resp = build_response(DEV_A, "Alpha", "desktop", 1716, &[], DEFAULT_TTL);
        assert!(!should_answer(&resp, DEV_A));

        // Answer SRV/TXT/A for our own instance/host
        let inst = instance_name_for(DEV_A);
        let mut srv_q = DnsPacket::new_query(0);
        srv_q.questions.push(Question::new(
            Name::new(&inst).expect("name"),
            QTYPE::TYPE(TYPE::SRV),
            QCLASS::CLASS(CLASS::IN),
            false,
        ));
        assert!(should_answer(
            &srv_q.build_bytes_vec_compressed().expect("encode"),
            DEV_A
        ));
        assert!(!should_answer(
            &srv_q.build_bytes_vec_compressed().expect("encode"),
            DEV_B
        ));
    }

    #[test]
    fn parse_discovered_variants() {
        let ip: Ipv4Addr = "192.168.1.42".parse().expect("ip");
        let src: Ipv4Addr = "192.168.1.99".parse().expect("ip");

        // Normal peer response with A record
        let resp = build_response(DEV_B, "Beta", "desktop", 1720, &[ip], DEFAULT_TTL);
        assert_eq!(
            parse_discovered(&resp, src, DEV_A),
            vec![DiscoveredService {
                device_id: DEV_B.to_owned(),
                protocol: 8,
                port: 1720,
                ip,
            }]
        );

        // Our own response is ignored
        assert!(parse_discovered(&resp, src, DEV_B).is_empty());

        // Without A record, falls back to source address
        let no_a = build_response(DEV_B, "Beta", "desktop", 1720, &[], DEFAULT_TTL);
        assert_eq!(
            parse_discovered(&no_a, src, DEV_A),
            vec![DiscoveredService {
                device_id: DEV_B.to_owned(),
                protocol: 8,
                port: 1720,
                ip: src,
            }]
        );

        // The sender itself comes first, and a public address of somebody else is not called
        let public: Ipv4Addr = "8.8.8.8".parse().expect("ip");
        for (listed, called) in [(&[ip, src][..], src), (&[public, ip], ip), (&[public], src)] {
            let resp = build_response(DEV_B, "Beta", "desktop", 1720, listed, DEFAULT_TTL);
            assert_eq!(parse_discovered(&resp, src, DEV_A)[0].ip, called);
        }

        // Protocol 7 is ignored
        let mut pkt = DnsPacket::new_reply(0);
        let inst_s = instance_name_for(DEV_B);
        let host_s = host_name_for(DEV_B);
        let inst = Name::new(&inst_s).expect("inst");
        let host = Name::new(&host_s).expect("host");
        pkt.answers.push(ResourceRecord::new(
            Name::new_unchecked(SERVICE_TYPE),
            CLASS::IN,
            DEFAULT_TTL,
            RData::PTR(PTR(inst.clone())),
        ));
        pkt.answers.push(ResourceRecord::new(
            inst.clone(),
            CLASS::IN,
            DEFAULT_TTL,
            RData::SRV(SRV {
                priority: 0,
                weight: 0,
                port: 1720,
                target: host,
            }),
        ));
        let mut txt = TXT::new();
        let _ = txt.add_attribute("id", Some(DEV_B.as_bytes()));
        let _ = txt.add_attribute("protocol", Some(b"7"));
        pkt.answers.push(ResourceRecord::new(
            inst,
            CLASS::IN,
            DEFAULT_TTL,
            RData::TXT(txt),
        ));
        let old_bytes = pkt.build_bytes_vec_compressed().expect("encode");
        assert!(parse_discovered(&old_bytes, src, DEV_A).is_empty());
    }
}
