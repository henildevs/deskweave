// SPDX-License-Identifier: GPL-3.0-only

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Instant;

use log::{debug, info, warn};
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender};

use crate::identity::Identity;
#[cfg(feature = "kvm")]
use crate::kvm::lane::RawLaneKeys;
use crate::limits::{AnnouncedCalls, Claim, PairFailures, RateLimiter};
use crate::netif::is_local;
#[cfg(feature = "notifications")]
use crate::notify::Notifications;
use crate::packet::{self, Packet};
use crate::pairing::{PairEffect, PairingMachine};
use crate::tls;
use crate::trust::{TrustStore, TrustedDevice, der_to_cert_pem};

/// A build without `kvm` has no lane keys: a value of this type cannot exist.
#[cfg(not(feature = "kvm"))]
type RawLaneKeys = std::convert::Infallible;

pub const MAX_UNPAIRED_LINKS: usize = 42;

pub enum LinkMsg {
    Send(Vec<u8>),
    StartPairTimer,
    StopPairTimer,
}

pub enum ClipboardEvent {
    Incoming {
        content: String,
    },
    IncomingConnect {
        content: String,
        timestamp: i64,
    },
    IncomingFile {
        device_id: String,
        peer_ip: IpAddr,
        cert_der: Vec<u8>,
        packet: Packet,
    },
    PeerReady(String),
    PeersChanged,
}

pub enum FilesEvent {
    Packet {
        device_id: String,
        peer_ip: IpAddr,
        packet: Packet,
    },
    Unpaired {
        device_id: String,
    },
    PairedOrRenamed,
}

pub enum KvmEvent {
    PeerReady {
        device_id: String,
        link_id: u64,
        peer_ip: IpAddr,
        /// `None`: this link has no lane, or its keys were handed over before.
        lane_keys: Option<RawLaneKeys>,
        /// Weak: the link ends when the registry drops its sender.
        tx: WeakUnboundedSender<LinkMsg>,
    },
    /// Unpaired; the link itself may stay open, and the device may pair again on it.
    Unpaired {
        device_id: String,
    },
    LinkLost {
        device_id: String,
    },
    IncomingPacket {
        device_id: String,
        packet: Packet,
    },
}

pub struct ActiveLink {
    pub id: u64,
    pub tx: UnboundedSender<LinkMsg>,
    pub addr: SocketAddr,
    /// Taken when the device is first ready for KVM.
    pub lane_keys: Option<RawLaneKeys>,
}

pub struct DeviceEntry {
    pub id: String,
    pub name: String,
    pub device_type: String,
    pub protocol_version: u16,
    pub paired: bool,
    pub pairing: PairingMachine,
    pub link: Option<ActiveLink>,
    pub peer_addr: Option<SocketAddr>,
    pub pings_received: u64,
    pub cert_der: Vec<u8>,
    pub last_connected: Option<Instant>,
    pub incoming_capabilities: HashSet<String>,
}

pub struct LinkMeta {
    pub id: String,
    pub name: String,
    pub device_type: String,
    pub protocol_version: u16,
    pub cert_der: Vec<u8>,
    pub addr: SocketAddr,
    pub incoming_capabilities: HashSet<String>,
    pub lane_keys: Option<RawLaneKeys>,
}

pub struct Registry {
    pub devices: HashMap<String, DeviceEntry>,
    pub trust: TrustStore,
    pub udp_ip_limiter: RateLimiter<IpAddr>,
    pub tcp_ip_limiter: RateLimiter<IpAddr>,
    pub device_id_limiter: RateLimiter<Claim>,
    pub announced_calls: AnnouncedCalls,
    /// Our own calls that have not failed.
    pub our_calls: RateLimiter<Claim>,
    /// Only calls from the device, and of these not the refused half of two crossed calls. The one
    /// above also counts our calls to it.
    pub incoming_id_limiter: RateLimiter<Claim>,
    pub pair_failures: PairFailures,
    /// Our requests to be called back that no link has followed: the same limit is good for them.
    pub call_backs: PairFailures,
    next_link_id: u64,
    our_spki: Vec<u8>,
    clipboard_tx: Option<UnboundedSender<ClipboardEvent>>,
    /// Only while receiving or sending files is on.
    files_tx: Option<UnboundedSender<FilesEvent>>,
    kvm_tx: Option<UnboundedSender<KvmEvent>>,
    #[cfg(feature = "notifications")]
    pub notifications: Notifications,
    /// The packet types we take, for as long as the program runs.
    incoming_types: Vec<&'static str>,
}

/// The address, if `announce_targets` could ever use it. Another one (public, or of Tailscale)
/// must not replace it.
fn local_ipv4(addr: SocketAddr) -> Option<Ipv4Addr> {
    match addr.ip().to_canonical() {
        IpAddr::V4(ip) if is_local(ip) => Some(ip),
        _ => None,
    }
}

impl Registry {
    pub fn new(trust: TrustStore, identity: &Identity, incoming_types: Vec<&'static str>) -> Self {
        let mut devices = HashMap::new();
        for td in trust.iter() {
            devices.insert(
                td.device_id.clone(),
                DeviceEntry {
                    id: td.device_id.clone(),
                    name: td.device_name.clone(),
                    device_type: td.device_type.clone(),
                    protocol_version: td.protocol_version,
                    paired: true,
                    pairing: PairingMachine::new(true),
                    link: None,
                    peer_addr: None,
                    pings_received: 0,
                    cert_der: td.cert_der.clone(),
                    last_connected: None,
                    incoming_capabilities: HashSet::new(),
                },
            );
        }

        Self {
            devices,
            trust,
            udp_ip_limiter: RateLimiter::new(),
            tcp_ip_limiter: RateLimiter::new(),
            device_id_limiter: RateLimiter::new(),
            announced_calls: AnnouncedCalls::default(),
            our_calls: RateLimiter::new(),
            incoming_id_limiter: RateLimiter::new(),
            pair_failures: PairFailures::new(),
            call_backs: PairFailures::new(),
            next_link_id: 1,
            our_spki: identity.spki_der.clone(),
            clipboard_tx: None,
            files_tx: None,
            kvm_tx: None,
            #[cfg(feature = "notifications")]
            notifications: Notifications::default(),
            incoming_types,
        }
    }

    pub fn set_clipboard_tx(&mut self, tx: UnboundedSender<ClipboardEvent>) {
        self.clipboard_tx = Some(tx);
    }

    pub fn set_files_tx(&mut self, tx: Option<UnboundedSender<FilesEvent>>) {
        self.files_tx = tx;
    }

    /// Does nothing while clipboard sync is off.
    pub fn put_on_clipboard(&self, text: &str) {
        if let Some(ref tx) = self.clipboard_tx {
            let _ = tx.send(ClipboardEvent::Incoming {
                content: text.to_owned(),
            });
        }
    }

    pub fn set_kvm_tx(&mut self, tx: UnboundedSender<KvmEvent>) {
        self.kvm_tx = Some(tx);
    }

    pub fn has_link(&self, device_id: &str) -> bool {
        self.devices
            .get(device_id)
            .is_some_and(|d| d.link.is_some())
    }

    pub fn peer_accepts_packet(&self, device_id: &str, pkt_type: &str) -> bool {
        self.devices.get(device_id).is_some_and(|d| {
            d.paired && d.link.is_some() && d.incoming_capabilities.contains(pkt_type)
        })
    }

    pub fn has_connected_clipboard_peer(&self) -> bool {
        self.devices.values().any(|d| {
            d.paired
                && d.link.is_some()
                && (d.incoming_capabilities.contains(packet::TYPE_CLIPBOARD)
                    || d.incoming_capabilities
                        .contains(packet::TYPE_CLIPBOARD_FILE))
        })
    }

    pub fn capable_peers(
        &self,
        pkt_type: &str,
    ) -> Vec<(String, IpAddr, Vec<u8>, UnboundedSender<LinkMsg>)> {
        self.devices
            .values()
            .filter_map(|entry| {
                if !entry.paired || !entry.incoming_capabilities.contains(pkt_type) {
                    return None;
                }
                let link = entry.link.as_ref()?;
                Some((
                    entry.id.clone(),
                    link.addr.ip().to_canonical(),
                    entry.cert_der.clone(),
                    link.tx.clone(),
                ))
            })
            .collect()
    }

    pub fn send_to_peer_if_capable(&self, device_id: &str, pkt: &Packet) -> bool {
        let Some(entry) = self.devices.get(device_id) else {
            return false;
        };
        if !entry.paired || !entry.incoming_capabilities.contains(&pkt.packet_type) {
            return false;
        }
        let Some(ref link) = entry.link else {
            return false;
        };
        link.tx.send(LinkMsg::Send(packet::encode(pkt))).is_ok()
    }

    pub fn send_to_capable_peers(&self, pkt: &Packet) -> Vec<String> {
        let encoded = packet::encode(pkt);
        let mut sent = Vec::new();
        for entry in self.devices.values() {
            if entry.paired
                && entry.incoming_capabilities.contains(&pkt.packet_type)
                && let Some(ref link) = entry.link
                && link.tx.send(LinkMsg::Send(encoded.clone())).is_ok()
            {
                sent.push(entry.id.clone());
            }
        }
        sent
    }

    pub fn is_trusted_downgrade(&self, device_id: &str, proto_version: u16) -> bool {
        self.trust
            .get(device_id)
            .is_some_and(|td| td.protocol_version > proto_version)
    }

    fn unpaired_link_count(&self) -> usize {
        self.devices
            .values()
            .filter(|d| !d.paired && d.link.is_some())
            .count()
    }

    /// Registers a verified link. Returns `Some((link_id, paired))` if accepted, or `None` if refused.
    pub fn add_link(
        &mut self,
        meta: LinkMeta,
        tx: UnboundedSender<LinkMsg>,
    ) -> Option<(u64, bool)> {
        let trusted = self.trust.get(&meta.id).cloned();
        let is_paired = trusted.is_some();

        if let Some(ref td) = trusted {
            if td.cert_der != meta.cert_der {
                warn!("certificate changed for {}, refusing connection", meta.id);
                return None;
            }
            if td.protocol_version > meta.protocol_version {
                warn!(
                    "protocol downgrade for {} ({} > {}), refusing connection",
                    meta.id, td.protocol_version, meta.protocol_version
                );
                return None;
            }
        }

        if let Some(existing) = self.devices.get(&meta.id)
            && existing.link.is_some()
            && existing.cert_der != meta.cert_der
        {
            warn!(
                "refusing replacement link for {} with different certificate",
                meta.id
            );
            return None;
        }

        let replacing = self.devices.get(&meta.id).is_some_and(|d| d.link.is_some());
        if !is_paired && !replacing && self.unpaired_link_count() >= MAX_UNPAIRED_LINKS {
            debug!(
                "unpaired link limit ({MAX_UNPAIRED_LINKS}) reached, refusing {}",
                meta.id
            );
            return None;
        }

        self.call_backs.clear(meta.addr.ip());
        let link_id = self.next_link_id;
        self.next_link_id += 1;

        if let Some(mut td) = trusted {
            let renamed = td.device_name != meta.name || td.device_type != meta.device_type;
            let address = local_ipv4(meta.addr).or(td.last_address);
            if renamed || td.last_address != address {
                td.device_name = meta.name.clone();
                td.device_type = meta.device_type.clone();
                td.last_address = address;
                if let Err(e) = self.trust.save(td) {
                    warn!("failed to update trust record for {}: {e}", meta.id);
                }
            }
            if renamed && let Some(ref tx) = self.files_tx {
                let _ = tx.send(FilesEvent::PairedOrRenamed);
            }
        }

        let entry = self
            .devices
            .entry(meta.id.clone())
            .or_insert_with(|| DeviceEntry {
                id: meta.id.clone(),
                name: meta.name.clone(),
                device_type: meta.device_type.clone(),
                protocol_version: meta.protocol_version,
                paired: is_paired,
                pairing: PairingMachine::new(is_paired),
                link: None,
                peer_addr: None,
                pings_received: 0,
                cert_der: meta.cert_der.clone(),
                last_connected: None,
                incoming_capabilities: HashSet::new(),
            });

        entry.name = meta.name.clone();
        entry.device_type = meta.device_type.clone();
        entry.protocol_version = meta.protocol_version;
        entry.paired = is_paired;
        entry.cert_der = meta.cert_der;
        entry.peer_addr = Some(meta.addr);
        entry.last_connected = Some(Instant::now());
        entry.incoming_capabilities = meta.incoming_capabilities;

        let mut lane_keys = meta.lane_keys;
        let weak_tx = tx.downgrade();
        // Dropping the old ActiveLink closes the old sender channel so the old task exits.
        entry.link = Some(ActiveLink {
            id: link_id,
            tx,
            addr: meta.addr,
            lane_keys: if is_paired { None } else { lane_keys.take() },
        });

        info!(
            "connected \"{}\" ({}) at {}:{} paired={}",
            meta.name,
            meta.id,
            meta.addr.ip().to_canonical(),
            meta.addr.port(),
            is_paired
        );

        if is_paired {
            if let Some(ref tx) = self.clipboard_tx {
                let _ = tx.send(ClipboardEvent::PeerReady(meta.id.clone()));
            }
            #[cfg(feature = "notifications")]
            self.notifications_ready(&meta.id);
            if let Some(ref tx) = self.kvm_tx {
                let _ = tx.send(KvmEvent::PeerReady {
                    device_id: meta.id,
                    link_id,
                    peer_ip: meta.addr.ip().to_canonical(),
                    lane_keys,
                    tx: weak_tx,
                });
            }
        }

        Some((link_id, is_paired))
    }

    pub fn remove_link(&mut self, device_id: &str, link_id: u64) {
        let Some(entry) = self.devices.get_mut(device_id) else {
            return;
        };
        if entry.link.as_ref().is_none_or(|l| l.id != link_id) {
            // Link was already replaced by a newer connection.
            return;
        }
        entry.link = None;
        entry.peer_addr = None;
        entry.incoming_capabilities.clear();
        entry.pairing.on_disconnect();
        info!("disconnected \"{}\" ({})", entry.name, entry.id);

        if !entry.paired {
            self.devices.remove(device_id);
        }
        #[cfg(feature = "notifications")]
        self.notifications.link_lost(device_id);
        if let Some(ref tx) = self.clipboard_tx {
            let _ = tx.send(ClipboardEvent::PeersChanged);
        }
        if let Some(ref tx) = self.kvm_tx {
            let _ = tx.send(KvmEvent::LinkLost {
                device_id: device_id.to_owned(),
            });
        }
    }

    pub fn apply_effects(&mut self, device_id: &str, effects: Vec<PairEffect>) {
        for effect in effects {
            match effect {
                PairEffect::Send(pkt) => {
                    if let Some(entry) = self.devices.get(device_id)
                        && let Some(ref link) = entry.link
                    {
                        let _ = link.tx.send(LinkMsg::Send(packet::encode(&pkt)));
                    }
                }
                PairEffect::StartTimer => {
                    if let Some(entry) = self.devices.get(device_id)
                        && let Some(ref link) = entry.link
                    {
                        let _ = link.tx.send(LinkMsg::StartPairTimer);
                    }
                }
                PairEffect::StopTimer => {
                    if let Some(entry) = self.devices.get(device_id)
                        && let Some(ref link) = entry.link
                    {
                        let _ = link.tx.send(LinkMsg::StopPairTimer);
                    }
                }
                PairEffect::SaveTrust => {
                    let mut kvm_ready = None;
                    if let Some(entry) = self.devices.get_mut(device_id) {
                        entry.paired = true;
                        let dev = TrustedDevice {
                            device_id: entry.id.clone(),
                            device_name: entry.name.clone(),
                            device_type: entry.device_type.clone(),
                            protocol_version: entry.protocol_version,
                            cert_pem: der_to_cert_pem(&entry.cert_der),
                            cert_der: entry.cert_der.clone(),
                            paired_at: packet::now_secs(),
                            last_address: entry.peer_addr.and_then(local_ipv4),
                        };
                        if let Err(e) = self.trust.save(dev) {
                            warn!("failed to save trust file for {device_id}: {e}");
                        }
                        if let Some(ref mut link) = entry.link {
                            let peer_ip = link.addr.ip().to_canonical();
                            let lane_keys = link.lane_keys.take();
                            kvm_ready = Some(KvmEvent::PeerReady {
                                device_id: device_id.to_owned(),
                                link_id: link.id,
                                peer_ip,
                                lane_keys,
                                tx: link.tx.downgrade(),
                            });
                        }
                    }
                    if let Some(ref tx) = self.clipboard_tx {
                        let _ = tx.send(ClipboardEvent::PeerReady(device_id.to_owned()));
                    }
                    if let Some(ref tx) = self.files_tx {
                        let _ = tx.send(FilesEvent::PairedOrRenamed);
                    }
                    if let Some(ready) = kvm_ready
                        && let Some(ref tx) = self.kvm_tx
                    {
                        let _ = tx.send(ready);
                    }
                    #[cfg(feature = "notifications")]
                    self.notifications_ready(device_id);
                }
                PairEffect::RemoveTrust => {
                    if let Some(entry) = self.devices.get_mut(device_id) {
                        entry.paired = false;
                    }
                    if let Err(e) = self.trust.remove(device_id) {
                        warn!("failed to remove trust file for {device_id}: {e}");
                    }
                    #[cfg(feature = "notifications")]
                    self.notifications.forget(device_id);
                    if let Some(ref tx) = self.clipboard_tx {
                        let _ = tx.send(ClipboardEvent::PeersChanged);
                    }
                    if let Some(ref tx) = self.files_tx {
                        let _ = tx.send(FilesEvent::Unpaired {
                            device_id: device_id.to_owned(),
                        });
                    }
                    if let Some(ref tx) = self.kvm_tx {
                        let _ = tx.send(KvmEvent::Unpaired {
                            device_id: device_id.to_owned(),
                        });
                    }
                }
                PairEffect::RecordFailure => {
                    if let Some(ip) = self
                        .devices
                        .get(device_id)
                        .and_then(|d| d.peer_addr.map(|a| a.ip().to_canonical()))
                    {
                        self.pair_failures.record(ip, Instant::now());
                    }
                }
                PairEffect::ClearFailures => {
                    if let Some(ip) = self
                        .devices
                        .get(device_id)
                        .and_then(|d| d.peer_addr.map(|a| a.ip().to_canonical()))
                    {
                        self.pair_failures.clear(ip);
                    }
                }
                PairEffect::LogInfo(msg) => info!("{msg}"),
                PairEffect::LogDebug(msg) => debug!("{msg}"),
            }
        }
    }

    pub fn handle_packet(&mut self, device_id: &str, link_id: u64, pkt: Packet) {
        let Some((name, is_paired, peer_ip, peer_cert_der, peer_spki)) =
            self.devices.get(device_id).and_then(|d| {
                if d.link.as_ref().is_none_or(|l| l.id != link_id) {
                    return None;
                }
                Some((
                    d.name.clone(),
                    d.paired,
                    d.peer_addr.map(|a| a.ip().to_canonical()),
                    d.cert_der.clone(),
                    tls::cert_spki_der(&d.cert_der),
                ))
            })
        else {
            return;
        };

        match pkt.packet_type.as_str() {
            packet::TYPE_IDENTITY => {}
            packet::TYPE_PAIR => {
                let Some(wants_pair) = pkt.body_bool("pair") else {
                    debug!("ignoring kdeconnect.pair without boolean 'pair' from {device_id}");
                    return;
                };
                let ts = pkt.body_i64("timestamp");
                let locked =
                    peer_ip.is_some_and(|ip| self.pair_failures.locked(ip, Instant::now()));
                let our_spki = self.our_spki.clone();
                let effects = match self.devices.get_mut(device_id) {
                    Some(entry) => entry.pairing.on_pair_packet(
                        wants_pair,
                        ts,
                        packet::now_secs(),
                        locked,
                        &our_spki,
                        &peer_spki,
                        &name,
                        device_id,
                    ),
                    None => return,
                };
                self.apply_effects(device_id, effects);
            }
            _ if !is_paired => {
                debug!(
                    "dropping packet {} from unpaired device {device_id}",
                    pkt.packet_type
                );
            }
            // Also the packets of a feature that is not built or is locked.
            other if !self.incoming_types.contains(&other) => {
                debug!("ignoring unsupported packet {other} from paired device {device_id}");
            }
            packet::TYPE_PING => {
                if let Some(entry) = self.devices.get_mut(device_id) {
                    entry.pings_received += 1;
                    info!("ping from \"{}\" ({})", entry.name, entry.id);
                }
            }
            packet::TYPE_CLIPBOARD => {
                if let Some(content) = pkt.body_str("content") {
                    debug!(
                        "clipboard: received {} bytes from {device_id}",
                        content.len()
                    );
                    if let Some(ref tx) = self.clipboard_tx {
                        let _ = tx.send(ClipboardEvent::Incoming {
                            content: content.to_owned(),
                        });
                    }
                } else {
                    debug!(
                        "ignoring kdeconnect.clipboard without string 'content' from {device_id}"
                    );
                }
            }
            packet::TYPE_CLIPBOARD_CONNECT => {
                if let Some(content) = pkt.body_str("content") {
                    let timestamp = pkt.body_i64("timestamp").unwrap_or(0);
                    debug!(
                        "clipboard: received connect {} bytes from {device_id}",
                        content.len()
                    );
                    if let Some(ref tx) = self.clipboard_tx {
                        let _ = tx.send(ClipboardEvent::IncomingConnect {
                            content: content.to_owned(),
                            timestamp,
                        });
                    }
                } else {
                    debug!(
                        "ignoring kdeconnect.clipboard.connect without string 'content' from {device_id}"
                    );
                }
            }
            packet::TYPE_CLIPBOARD_FILE => {
                let Some(peer_ip) = peer_ip else {
                    return;
                };
                debug!("clipboard: received file offer from {device_id}");
                if let Some(ref tx) = self.clipboard_tx {
                    let _ = tx.send(ClipboardEvent::IncomingFile {
                        device_id: device_id.to_owned(),
                        peer_ip,
                        cert_der: peer_cert_der,
                        packet: pkt,
                    });
                }
            }
            packet::TYPE_SHARE | packet::TYPE_SHARE_UPDATE => {
                if let (Some(tx), Some(peer_ip)) = (&self.files_tx, peer_ip) {
                    let _ = tx.send(FilesEvent::Packet {
                        device_id: device_id.to_owned(),
                        peer_ip,
                        packet: pkt,
                    });
                } else {
                    debug!("files: ignoring a packet from {device_id}, files are off");
                }
            }
            #[cfg(feature = "notifications")]
            packet::TYPE_NOTIFICATION => {
                self.notifications
                    .on_packet(device_id, peer_ip, peer_cert_der, pkt);
            }
            other if other.starts_with(packet::KVM_PREFIX) => {
                if let Some(ref tx) = self.kvm_tx {
                    let _ = tx.send(KvmEvent::IncomingPacket {
                        device_id: device_id.to_owned(),
                        packet: pkt,
                    });
                }
            }
            _ => {}
        }
    }

    pub fn handle_pair_timeout(&mut self, device_id: &str, link_id: u64) {
        let effects = match self.devices.get_mut(device_id) {
            Some(entry) if entry.link.as_ref().is_some_and(|l| l.id == link_id) => {
                entry.pairing.on_timeout()
            }
            _ => return,
        };
        self.apply_effects(device_id, effects);
    }

    pub fn list_devices_json(&self) -> Vec<Value> {
        let mut items: Vec<&DeviceEntry> = self.devices.values().collect();
        items.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        items
            .into_iter()
            .map(|d| {
                let addr = d
                    .peer_addr
                    .map(|a| format!("{}:{}", a.ip().to_canonical(), a.port()));
                json!({
                    "id": d.id,
                    "name": d.name,
                    "type": d.device_type,
                    "paired": d.paired,
                    "connected": d.link.is_some(),
                    "address": addr,
                    "pair_state": d.pairing.state().as_str(),
                    "verification": d.pairing.pending_code(),
                    "pings_received": d.pings_received,
                })
            })
            .collect()
    }

    pub fn our_spki(&self) -> &[u8] {
        &self.our_spki
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::identity;

    #[test]
    fn a_connection_saves_the_address_only_if_it_has_changed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ours = identity::load_or_create(&tmp.path().join("a"), &tmp.path().join("b"));
        let (id, _, cert_pem, _) = identity::generate_self_signed().expect("certificate");
        let cert_der = identity::parse_cert_pem(&cert_pem).expect("parse").to_vec();
        let mut trust = TrustStore::load(tmp.path()).expect("load");
        let phone = TrustedDevice {
            device_id: id.clone(),
            device_name: "Phone".to_owned(),
            device_type: "phone".to_owned(),
            protocol_version: 8,
            cert_der: cert_der.clone(),
            cert_pem,
            paired_at: 0,
            last_address: None,
        };
        trust.save(phone).expect("save");
        let mut registry = Registry::new(trust, &ours.expect("identity"), Vec::new());
        let mut connect = |address: &str| {
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            let meta = LinkMeta {
                id: id.clone(),
                name: "Phone".to_owned(),
                device_type: "phone".to_owned(),
                protocol_version: 8,
                cert_der: cert_der.clone(),
                addr: format!("{address}:1716").parse().expect("address"),
                incoming_capabilities: HashSet::new(),
                lane_keys: None,
            };
            registry.add_link(meta, tx).expect("accepted");
            let saved = TrustStore::load(tmp.path()).expect("reload");
            saved.get(&id).and_then(|d| d.last_address)
        };
        let [home, work] = [Ipv4Addr::new(10, 0, 0, 7), Ipv4Addr::new(192, 168, 1, 7)];
        assert_eq!(connect("10.0.0.7"), Some(home));
        assert_eq!(connect("192.168.1.7"), Some(work));
        assert_eq!(connect("100.64.0.7"), Some(work), "of Tailscale");
        assert_eq!(connect("[fd00::7]"), Some(work));

        fs::remove_dir_all(tmp.path().join("trusted")).expect("remove");
        assert_eq!(connect("192.168.1.7"), None, "written without a change");
    }
}
