// SPDX-License-Identifier: GPL-3.0-only

use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::rc::Rc;
use std::time::Instant;

use log::debug;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;

use crate::link::{self, LinkContext};
use crate::packet::{self, Packet};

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
    targets.len()
}

pub async fn listen_loop(socket: Rc<UdpSocket>, ctx: Rc<LinkContext>, tcp_port: u16) {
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
        if sender_ip.is_loopback() && !ctx.test_mode {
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

        let pkt = match packet::decode(&buf[..len]) {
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
        if !(packet::TCP_PORT_MIN..=packet::TCP_PORT_MAX).contains(&peer_tcp_port) && !ctx.test_mode
        {
            continue;
        }

        {
            let mut reg = ctx.registry.borrow_mut();
            if reg
                .device_id_limiter
                .limited(device_id.clone(), Instant::now())
            {
                continue;
            }
            if reg.has_link(&device_id) {
                continue;
            }
            if reg.is_trusted_downgrade(&device_id, proto) {
                debug!("ignoring discovery downgrade from {device_id}");
                continue;
            }
        }

        let connect_addr = SocketAddr::new(sender_ip, peer_tcp_port);
        let reverse_port = if ctx.test_mode {
            sender.port()
        } else {
            packet::UDP_PORT
        };
        let reverse_addr = SocketAddr::new(sender_ip, reverse_port);
        let sock_clone = Rc::clone(&socket);
        let ctx_clone = Rc::clone(&ctx);

        tokio::task::spawn_local(async move {
            let tcp_ok = link::connect_outgoing(
                Rc::clone(&ctx_clone),
                connect_addr,
                Some((device_id, proto)),
            )
            .await;
            if !tcp_ok {
                let pkt = Packet::udp_announcement(
                    &ctx_clone.identity.device_id,
                    &ctx_clone.identity.device_name,
                    tcp_port,
                );
                let payload = packet::encode(&pkt);
                if let Err(e) = sock_clone.send_to(&payload, reverse_addr).await {
                    debug!("failed to send reverse-connection announcement to {reverse_addr}: {e}");
                }
            }
        });
    }
}
