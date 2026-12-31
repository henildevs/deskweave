// SPDX-License-Identifier: GPL-3.0-only

use std::cell::RefCell;
use std::collections::HashSet;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use log::{debug, info, warn};
use serde_json::Value;
use tokio::sync::OwnedSemaphorePermit;
use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender};
use tokio::sync::{Notify, oneshot, watch};

use crate::calls::Calls;
use crate::changes::{self, Changes};
use crate::colour::{self, Colour};
use crate::features::{self, COMPUTERS, Features};
use crate::few::FewMap;
use crate::identity::Identity;
use crate::json::json;
#[cfg(feature = "kvm")]
use crate::kvm::lane::RawLaneKeys;
use crate::limits::{AnnouncedCalls, Claim, PairFailures, RateLimiter};
use crate::netif::{self, is_local};
#[cfg(feature = "notifications")]
use crate::notify::Notifications;
use crate::number::{self, Number};
use crate::packet::{self, Capabilities, Packet};
use crate::pairing::{PairEffect, PairState, PairingMachine};
use crate::place::{Taken, Told};
use crate::saving::{self, Saving};
use crate::tls;
use crate::trust::{TrustStore, TrustedDevice, der_to_cert_pem};

/// A build without `kvm` has no lane keys: a value of this type cannot exist.
#[cfg(not(feature = "kvm"))]
type RawLaneKeys = std::convert::Infallible;

pub const MAX_UNPAIRED_LINKS: usize = 42;
/// So many new colours of one device count in [`COLOUR_TIME`]. Each is written to the disk, told to the app, and
/// may change ours. A person who tries all six a few times stays below it.
const MAX_COLOURS: u8 = 30;
const COLOUR_TIME: Duration = Duration::from_secs(60);

/// Whether one more counts, see [`MAX_COLOURS`].
pub(crate) fn counts(counted: &mut Option<(Instant, u8)>) -> bool {
    let now = Instant::now();
    let before = counted.filter(|(since, _)| now.duration_since(*since) < COLOUR_TIME);
    let (since, came) = before.unwrap_or((now, 0));
    *counted = Some((since, MAX_COLOURS.min(came + 1)));
    came < MAX_COLOURS
}

pub enum LinkMsg {
    /// The link sends it only if the device may get it.
    Send(Packet),
    /// The device is silent. Ends the link soon if its system does not answer what is sent next.
    Check,
    /// Ends the link. Dropping the registry's sender may not be enough: a transfer has one too.
    Close,
}

pub enum ClipboardEvent {
    Incoming {
        device_id: String,
        content: String,
    },
    IncomingConnect {
        device_id: String,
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
        /// When it came: before or after files were let go here.
        at: Instant,
        /// The link that it came on says that the sender waits until a file is saved. That link can be gone when somebody
        /// looks at the packet.
        is_awaited: bool,
        /// And that it names the job of a file, and its place there.
        has_job: bool,
    },
    /// The device may not send us files any more, or not get any. Also when it is unpaired.
    NotAllowed {
        device_id: String,
        feature: &'static str,
    },
    Renamed,
    /// It lets files go here, and sends them next.
    #[cfg(feature = "drag")]
    Dropped(String),
}

/// Who may control whom.
#[derive(Clone, Copy)]
pub struct Ways {
    /// We may control it, and it lets us. Its edge opens only then: else each push there would hold the pointer until it is
    /// clear that nobody answers.
    pub takes_enter: bool,
    /// It may control this computer, and can.
    pub may_control: bool,
    /// Between the two of us a step of the pointer counts scaled pixels.
    pub is_scaled: bool,
}

pub enum KvmEvent {
    PeerReady {
        device_id: String,
        peer_ip: IpAddr,
        /// `None`: this link has no lane.
        lane_keys: Option<RawLaneKeys>,
        ways: Ways,
        /// Weak: the link ends when the registry drops its sender.
        tx: WeakUnboundedSender<LinkMsg>,
        /// Gone as soon as the device may not drive any more. What waits in the queue then counts no more.
        may: Weak<()>,
    },
    /// Also when the device is unpaired. Its link may stay open then, but the lane does not ask for
    /// each datagram, so it must end.
    LinkLost {
        device_id: String,
        /// It went away by itself. Else this computer took the mouse from it.
        may_control: bool,
    },
    IncomingPacket {
        device_id: String,
        packet: Packet,
        /// When it came. Files that come right after it may be handled earlier.
        at: Instant,
        /// Its part of what may wait of this link. Dropped when the packet is done, and then the link reads on.
        room: Option<OwnedSemaphorePermit>,
    },
}

/// For the picture of a screen, `screen/mod.rs`.
#[cfg(feature = "screen")]
pub enum ScreenEvent {
    /// From this device, on this link.
    Packet(String, u64, Packet),
    /// This device has a new link, or none any more, or is not paired any more.
    Link(String),
}

pub struct ActiveLink {
    pub id: u64,
    pub tx: UnboundedSender<LinkMsg>,
    pub addr: SocketAddr,
    /// The address of this computer that it began with.
    pub ours: SocketAddr,
    /// The lists that this link was sent. `None`: they count no more, the device was unpaired, or
    /// its choice changed while the link was starting.
    listed: Option<Capabilities>,
    /// See [`KvmEvent::PeerReady`]. `tx` cannot say it: a transfer of files holds one, too, and the link of an unpaired
    /// device stays.
    may_drive: Option<Rc<()>>,
    /// It sent something although we are not paired, and was told so.
    told: bool,
    /// For [`link::ask_after`].
    pub asks: Option<socket2::Socket>,
}

impl ActiveLink {
    /// Nothing can come or go for now: this computer does not have the address.
    pub fn is_cut(&self) -> bool {
        netif::is_lost(self.ours)
    }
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
    /// The port where it took our last call that became a link.
    pub port: Option<u16>,
    pub pings_received: u64,
    pub cert_der: Vec<u8>,
    pub last_connected: Option<Instant>,
    pub incoming_capabilities: HashSet<String>,
    pub outgoing_capabilities: HashSet<String>,
    /// When the pairing that waits for a yes runs out, there or here. A new link changes nothing
    /// in it, or a device could make its request last for ever.
    request_ends: Option<Instant>,
    /// Its last request was refused for this.
    no_pairing: Option<&'static str>,
    /// Since when its new colours are counted, and how many came. A new link does not start it again.
    colours: Option<(Instant, u8)>,
    /// The same for the places.
    pub(crate) places: Option<(Instant, u8)>,
    /// Where it stands beside this computer, as it told on this link.
    pub told: Option<Told>,
    /// Which edges here are taken by others, as it was told last.
    pub(crate) taken_told: Taken,
    /// Since when it is counted how often its place here followed that, and how often.
    pub followed: Option<(Instant, u8)>,
    /// What the pop-ups about who goes and is back have told.
    #[cfg(all(feature = "icon", not(target_os = "macos")))]
    pub arrival: Option<crate::arrivals::Known>,
    /// It was paired by the number, in memory only. Gone with the pairing.
    pub numbered: Option<Numbered>,
    /// For ten minutes after that.
    pub(crate) setup: Option<Box<crate::setup::Setup>>,
    /// Since when its setup packets are counted, and how many came.
    pub(crate) setups: Option<(Instant, u8)>,
}

/// A pairing that came by the number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Numbered {
    pub at: Instant,
    /// The number was typed on this computer, and shown on the other one.
    pub typed_here: bool,
}

impl DeviceEntry {
    /// Only what never changes, and whether it is paired. It has no name yet.
    fn new(id: &str, cert_der: &[u8], paired: bool) -> Self {
        Self {
            id: id.to_owned(),
            name: String::new(),
            device_type: String::new(),
            protocol_version: 0,
            paired,
            pairing: PairingMachine::new(paired),
            link: None,
            peer_addr: None,
            port: None,
            pings_received: 0,
            cert_der: cert_der.to_vec(),
            last_connected: None,
            incoming_capabilities: HashSet::new(),
            outgoing_capabilities: HashSet::new(),
            request_ends: None,
            no_pairing: None,
            colours: None,
            places: None,
            told: None,
            taken_told: Taken::default(),
            followed: None,
            #[cfg(all(feature = "icon", not(target_os = "macos")))]
            arrival: None,
            numbered: None,
            setup: None,
            setups: None,
        }
    }

    /// It pairs only by the number.
    pub fn names_number(&self) -> bool {
        let cap = number::CAPABILITY;
        self.incoming_capabilities.contains(cap) || self.outgoing_capabilities.contains(cap)
    }

    /// What a person is told, in the app and by the icon.
    pub fn is_connected(&self) -> bool {
        self.link.as_ref().is_some_and(|link| !link.is_cut())
    }
}

pub struct LinkMeta {
    pub id: String,
    pub name: String,
    pub device_type: String,
    pub protocol_version: u16,
    pub cert_der: Vec<u8>,
    pub addr: SocketAddr,
    pub ours: SocketAddr,
    pub incoming_capabilities: HashSet<String>,
    pub outgoing_capabilities: HashSet<String>,
    /// The lists that we sent.
    pub listed: Capabilities,
    pub lane_keys: Option<RawLaneKeys>,
}

#[cfg(test)]
impl LinkMeta {
    /// Of a computer on this one, which can do nothing.
    pub(crate) fn example(id: &str, listed: Capabilities) -> Self {
        let here = SocketAddr::from(([127, 0, 0, 1], 1716));
        Self {
            id: id.to_owned(),
            name: "Laptop".to_owned(),
            device_type: "laptop".to_owned(),
            protocol_version: packet::PROTOCOL_VERSION,
            cert_der: Vec::new(),
            addr: here,
            ours: here,
            incoming_capabilities: HashSet::new(),
            outgoing_capabilities: HashSet::new(),
            listed,
            lane_keys: None,
        }
    }
}

/// See [`end_pairings`].
struct NewPairing {
    device_id: String,
    number: u64,
    our_yes: Option<Packet>,
    saving: Saving,
    done: oneshot::Sender<io::Result<()>>,
}

/// Our yes goes out only when the pairing is on the disk: else the other computer could believe in one that is gone here
/// after a crash.
pub async fn end_pairings(registry: Rc<RefCell<Registry>>) {
    let (tx, mut new) = tokio::sync::mpsc::unbounded_channel();
    registry.borrow_mut().paired_tx = Some(tx);
    while let Some(pairing) = new.recv().await {
        let saved = pairing.saving.await;
        let mut registry = registry.borrow_mut();
        let number = pairing.number;
        registry.is_saved(&pairing.device_id, number, pairing.our_yes, saved.is_ok());
        let _ = pairing.done.send(saved);
    }
}

pub struct Registry {
    pub devices: FewMap<String, DeviceEntry>,
    pub trust: TrustStore,
    pub changes: Changes,
    /// Whether another computer drives this one: the clipboard of a Mac is looked at more often then.
    pub driven: watch::Sender<bool>,
    pub(crate) features: Rc<Features>,
    /// Told when a device is unpaired: maybe something needs to run no more.
    pub unpaired: Rc<Notify>,
    /// Told when a paired computer has another colour: maybe ours has to change.
    pub coloured: Rc<Notify>,
    /// Told when the place of a device may have to follow what it told.
    pub placed: Rc<Notify>,
    /// Told when there is something to do for an open setup.
    pub(crate) setup_news: Rc<Notify>,
    /// Told when the time for a yes begins or ends: `end_requests` must run.
    pub pair_timer: Rc<Notify>,
    /// New pairings on their way to the disk, for [`end_pairings`].
    paired_tx: Option<UnboundedSender<NewPairing>>,
    /// The number of each of them that still counts: a device can be unpaired and paired again meanwhile.
    pub(crate) new_pairings: FewMap<String, u64>,
    /// Gets each pairing by the number once it is saved.
    /// Gets each paired device that has ended its link, and where it was.
    ended_tx: Option<UnboundedSender<(String, SocketAddr, bool)>>,
    pub udp_ip_limiter: RateLimiter<IpAddr>,
    tcp_ip_limiter: RateLimiter<IpAddr>,
    /// Of its own, so that others never fill it.
    known_ip_limiter: RateLimiter<IpAddr>,
    pub device_id_limiter: RateLimiter<Claim>,
    pub announced_calls: AnnouncedCalls,
    pub calls: Calls,
    /// Only calls from the device, and of these not the refused half of two crossed calls. `device_id_limiter`
    /// also counts our calls to it.
    pub incoming_id_limiter: RateLimiter<Claim>,
    pub pair_failures: PairFailures,
    /// Our requests to be called back that no link has followed: the same limit is good for them.
    pub call_backs: PairFailures,
    next_link_id: u64,
    /// Who may still believe that we are paired, and hears our no at the next link. The ID and the
    /// certificate, as anybody can come with the ID of another one. Only devices that our user has
    /// asked or paired, so strangers cannot fill it.
    may_believe: Vec<(String, Vec<u8>)>,
    our_spki: Vec<u8>,
    pub(crate) our_id: String,
    /// Who shows the number, who types it, and the try.
    pub number: Number,
    /// The `type` that waits for its try, and gets what is on its way to the disk.
    pub number_answer: Option<oneshot::Sender<Result<Option<Saving>, &'static str>>>,
    clipboard_tx: Option<UnboundedSender<ClipboardEvent>>,
    /// Only while receiving or sending files is on.
    files_tx: Option<UnboundedSender<FilesEvent>>,
    kvm_tx: Option<UnboundedSender<KvmEvent>>,
    #[cfg(feature = "screen")]
    screen_tx: Option<UnboundedSender<ScreenEvent>>,
    #[cfg(feature = "notifications")]
    pub notifications: Notifications,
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
    pub fn new(trust: TrustStore, identity: &Identity, features: Rc<Features>) -> Self {
        let mut devices = FewMap::default();
        for td in trust.iter() {
            devices.insert(
                td.device_id.clone(),
                DeviceEntry {
                    id: td.device_id.clone(),
                    name: td.device_name.clone(),
                    device_type: td.device_type.clone(),
                    protocol_version: td.protocol_version,
                    ..DeviceEntry::new(&td.device_id, &td.cert_der, true)
                },
            );
        }

        let changes = Changes::default();
        Self {
            devices,
            trust,
            #[cfg(feature = "notifications")]
            notifications: Notifications::new(changes.clone()),
            changes,
            driven: watch::Sender::default(),
            features,
            unpaired: Rc::default(),
            coloured: Rc::default(),
            placed: Rc::default(),
            setup_news: Rc::default(),
            pair_timer: Rc::default(),
            paired_tx: None,
            new_pairings: FewMap::default(),
            ended_tx: None,
            udp_ip_limiter: RateLimiter::new(),
            tcp_ip_limiter: RateLimiter::new(),
            known_ip_limiter: RateLimiter::new(),
            device_id_limiter: RateLimiter::new(),
            announced_calls: AnnouncedCalls::default(),
            calls: Calls::default(),
            incoming_id_limiter: RateLimiter::new(),
            pair_failures: PairFailures::new(),
            call_backs: PairFailures::new(),
            next_link_id: 1,
            may_believe: Vec::new(),
            our_spki: identity.spki_der.clone(),
            our_id: identity.device_id.clone(),
            number: Number::new(&identity.device_id, &identity.spki_der),
            number_answer: None,
            clipboard_tx: None,
            files_tx: None,
            kvm_tx: None,
            #[cfg(feature = "screen")]
            screen_tx: None,
        }
    }

    /// Whether this device is paired and may use a feature: [`Features::allows`].
    pub fn allows(&self, device_id: &str, feature: &str) -> bool {
        let device = self.trust.get(device_id);
        device.is_some_and(|device| self.features.allows(device, feature))
    }

    /// The user sits there and does something that these devices should get. Those without a link are called.
    pub fn want(&self, who: impl Fn(&TrustedDevice) -> bool) {
        let is_missing = |device: &&TrustedDevice| !self.has_link(&device.device_id) && who(device);
        let missing = self.trust.iter().filter(is_missing);
        let mut devices = self.changes.wanted.devices.borrow_mut();
        devices.extend(missing.map(|device| device.device_id.clone()));
        if !devices.is_empty() {
            self.changes.wanted.news.notify_one();
        }
    }

    /// Not a phone: it sleeps, and people copy all day.
    pub fn want_for_copy(&self) {
        self.want(|device| {
            COMPUTERS.contains(&device.device_type.as_str())
                && self.features.may_send(device, packet::TYPE_CLIPBOARD)
        });
    }

    /// Whether we send this device a packet. The link asks this for each one that goes out.
    pub fn may_send(&self, device_id: &str, packet_type: &str) -> bool {
        let always = [packet::TYPE_IDENTITY, packet::TYPE_PAIR, packet::TYPE_PING];
        let device = self.trust.get(device_id);
        always.contains(&packet_type)
            || packet_type.starts_with(number::PREFIX)
            || device.is_some_and(|device| {
                packet_type == packet::TYPE_COLOUR
                    || packet_type.starts_with(packet::SETUP_PREFIX)
                    || self.features.may_send(device, packet_type)
            })
    }

    /// The paired device with this certificate: only the one in the trust record counts.
    pub fn paired_with(&self, cert_der: &[u8]) -> Option<&TrustedDevice> {
        let device = self.trust.get(&tls::cert_device_id(cert_der)?);
        device.filter(|device| device.cert_der == cert_der)
    }

    /// The lists for whoever has this certificate.
    pub fn capabilities_for(&self, cert_der: &[u8]) -> Capabilities {
        self.features.capabilities(self.paired_with(cert_der))
    }

    /// Whether a paired device was at this address the last time.
    pub fn was_paired_at(&self, ip: IpAddr) -> bool {
        let mut addresses = self.trust.iter().filter_map(|device| device.last_address);
        addresses.any(|address| ip == address)
    }

    /// Whether this address has called a moment ago, or there are too many others.
    pub fn is_call_limited(&mut self, ip: IpAddr, now: Instant) -> bool {
        if self.was_paired_at(ip) {
            self.known_ip_limiter.limited(ip, now)
        } else {
            self.tcp_ip_limiter.limited(ip, now)
        }
    }

    /// The words of these features that a connected device does not allow on its side yet: it takes
    /// nothing of what we would send for them.
    pub fn not_there(&self, device_id: &str, ids: &[&str]) -> Vec<&'static str> {
        let device = self.devices.get(device_id).filter(|d| d.link.is_some());
        let Some(device) = device else {
            return Vec::new();
        };
        let takes = |id: &&str| {
            let mut types = features::find(id).into_iter().flat_map(|f| f.outgoing);
            types.any(|t| device.incoming_capabilities.contains(*t))
        };
        // What only comes from there needs nothing of it.
        let sends = |id: &&str| features::find(id).is_ok_and(|f| !f.outgoing.is_empty());
        let words = features::WORDS.iter().filter(|w| {
            // Nothing is sent for that one.
            w.word != features::SWAP_CONTROL
                && w.features.iter().any(|id| ids.contains(id) && sends(id))
                && !w.features.iter().any(takes)
        });
        words.map(|w| w.word).collect()
    }

    /// Closes the link of a paired device if it was sent other lists than the device should have
    /// now, and returns its address. What a device may do is fixed for as long as a link lives.
    pub fn close_outdated_link(&mut self, device_id: &str) -> Option<SocketAddr> {
        let lists = self.features.capabilities(Some(self.trust.get(device_id)?));
        let link = self.devices.get(device_id)?.link.as_ref()?;
        if link.listed.as_ref() == Some(&lists) {
            return None;
        }
        let (id, addr) = (link.id, link.addr);
        let _ = link.tx.send(LinkMsg::Close);
        self.end_link(device_id, id, false);
        Some(addr)
    }

    /// Ends what still runs for a device that has just lost these features. The rest ends with
    /// the link.
    pub fn take_away(&mut self, device_id: &str, lost: &[&'static str]) {
        #[cfg(feature = "notifications")]
        if lost.contains(&features::NOTIFICATIONS_RECEIVE) {
            self.notifications.forget(device_id);
        }
        for &feature in lost {
            if [features::FILES_RECEIVE, features::FILES_SEND].contains(&feature)
                && let Some(ref tx) = self.files_tx
            {
                let _ = tx.send(FilesEvent::NotAllowed {
                    device_id: device_id.to_owned(),
                    feature,
                });
            }
        }
    }

    pub fn set_clipboard_tx(&mut self, tx: UnboundedSender<ClipboardEvent>) {
        self.clipboard_tx = Some(tx);
    }

    pub fn set_files_tx(&mut self, tx: Option<UnboundedSender<FilesEvent>>) {
        self.files_tx = tx;
    }

    /// Only if this device may put something on the clipboard. A text that it shares comes as a file does.
    pub fn put_on_clipboard(&self, device_id: &str, text: &str) {
        if self.allows(device_id, features::CLIPBOARD_RECEIVE)
            && let Some(ref tx) = self.clipboard_tx
        {
            let _ = tx.send(ClipboardEvent::Incoming {
                device_id: device_id.to_owned(),
                content: text.to_owned(),
            });
        }
    }

    pub fn set_ended_tx(&mut self, tx: UnboundedSender<(String, SocketAddr, bool)>) {
        self.ended_tx = Some(tx);
    }

    pub fn set_kvm_tx(&mut self, tx: UnboundedSender<KvmEvent>) {
        self.kvm_tx = Some(tx);
    }

    #[cfg(feature = "screen")]
    pub fn set_screen_tx(&mut self, tx: UnboundedSender<ScreenEvent>) {
        self.screen_tx = Some(tx);
    }

    #[cfg(feature = "screen")]
    fn tell_screen(&self, event: ScreenEvent) {
        if let Some(tx) = &self.screen_tx {
            let _ = tx.send(event);
        }
    }

    pub fn has_link(&self, device_id: &str) -> bool {
        self.devices
            .get(device_id)
            .is_some_and(|d| d.link.is_some())
    }

    /// The link of a device that may get this packet type and takes it.
    pub fn link_for(&self, device_id: &str, pkt_type: &str) -> Option<&ActiveLink> {
        let entry = self.devices.get(device_id)?;
        let takes = entry.incoming_capabilities.contains(pkt_type);
        let link = entry.link.as_ref().filter(|_| takes)?;
        self.may_send(device_id, pkt_type).then_some(link)
    }

    pub fn peer_accepts_packet(&self, device_id: &str, pkt_type: &str) -> bool {
        self.link_for(device_id, pkt_type).is_some()
    }

    /// Also one that only gives: what is copied here in between makes its next text new again.
    pub fn has_connected_clipboard_peer(&self) -> bool {
        let types = [packet::TYPE_CLIPBOARD, packet::TYPE_CLIPBOARD_FILE];
        let gives = |entry: &DeviceEntry, t| {
            entry.link.is_some()
                && entry.outgoing_capabilities.contains(t)
                && self.may_receive(&entry.id, t)
        };
        let shares = |entry: &DeviceEntry| {
            (types.iter()).any(|t| self.peer_accepts_packet(&entry.id, t) || gives(entry, t))
        };
        self.devices.values().any(shares)
    }

    pub fn capable_peers(
        &self,
        pkt_type: &str,
    ) -> Vec<(String, IpAddr, Vec<u8>, UnboundedSender<LinkMsg>)> {
        self.devices
            .values()
            .filter_map(|entry| {
                let link = self.link_for(&entry.id, pkt_type)?;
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
        self.link_for(device_id, &pkt.packet_type)
            .is_some_and(|link| link.tx.send(LinkMsg::Send(pkt.clone())).is_ok())
    }

    pub fn send_to_capable_peers(&self, pkt: &Packet) -> Vec<String> {
        let ids = self.devices.keys();
        let sent = ids.filter(|id| self.send_to_peer_if_capable(id, pkt));
        sent.cloned().collect()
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
    #[expect(
        clippy::too_many_lines,
        reason = "first every reason to refuse, then one new state; the order matters"
    )]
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
                self.trust.remember(td);
            }
            if renamed {
                self.renamed();
            }
        }
        if !meta.incoming_capabilities.contains(packet::TYPE_COLOUR) {
            // It went back to an older version, so what it told once holds no more.
            self.set_own_colour(&meta.id, None, None);
        }

        let names_number = [&meta.incoming_capabilities, &meta.outgoing_capabilities]
            .iter()
            .any(|list| list.contains(number::CAPABILITY));
        let entry = self.devices.get_or_insert_with(meta.id.clone(), || {
            DeviceEntry::new(&meta.id, &meta.cert_der, is_paired)
        });

        // Their yes was for the other certificate. Its link is gone, else this one was refused.
        if !is_paired && entry.cert_der != meta.cert_der {
            warn!("certificate changed for {}, it is not paired", meta.id);
            entry.pairing = PairingMachine::new(false);
            entry.port = None;
            let old = std::mem::take(&mut entry.cert_der);
            self.may_believe.push((meta.id.clone(), old));
        }
        entry.name = meta.name.clone();
        entry.device_type = meta.device_type.clone();
        entry.protocol_version = meta.protocol_version;
        entry.paired = is_paired;
        let device = (meta.id.clone(), meta.cert_der);
        entry.cert_der.clone_from(&device.1);
        entry.peer_addr = Some(meta.addr);
        entry.last_connected = Some(Instant::now());
        entry.incoming_capabilities = meta.incoming_capabilities;
        entry.outgoing_capabilities = meta.outgoing_capabilities;

        let believes = self.may_believe.iter().position(|d| *d == device);
        if let Some(at) = believes {
            self.may_believe.swap_remove(at);
            let _ = tx.send(LinkMsg::Send(Packet::pair_reject()));
        }

        let weak_tx = tx.downgrade();
        let may_drive = Rc::new(());
        let may = Rc::downgrade(&may_drive);
        // A change while the link was starting: its lane keys fit the choice of now, its lists do
        // not. So it must end, also if the next change makes these lists right again.
        let current = self.features.capabilities(self.trust.get(&meta.id));
        // Dropping the old ActiveLink closes the old sender channel so the old task exits.
        entry.told = None;
        entry.link = Some(ActiveLink {
            id: link_id,
            tx,
            addr: meta.addr,
            ours: meta.ours,
            listed: (meta.listed == current).then_some(meta.listed),
            may_drive: Some(may_drive),
            told: false,
            asks: None,
        });

        self.changes.mark(changes::DEVICES);
        info!(
            "connected \"{}\" ({}) at {}:{} paired={}",
            meta.name,
            meta.id,
            meta.addr.ip().to_canonical(),
            meta.addr.port(),
            is_paired
        );

        if names_number {
            // A new link is a new connection: a try on the old one is over.
            let now = Instant::now();
            self.number_do(|n| {
                let mut fx = n.unlinked(&meta.id, now);
                fx.extend(n.linked(&meta.id, is_paired));
                fx
            });
        }
        if is_paired {
            self.tell_colour(&meta.id);
            self.tell_place(&meta.id);
            self.tell_setup_again(&meta.id);
            if let Some(ref tx) = self.clipboard_tx {
                let _ = tx.send(ClipboardEvent::PeerReady(meta.id.clone()));
            }
            #[cfg(feature = "notifications")]
            self.notifications_ready(&meta.id);
            #[cfg(feature = "screen")]
            self.tell_screen(ScreenEvent::Link(meta.id.clone()));
            // The lane does not ask for each datagram, so only a device that may use it gets keys.
            let kvm = [features::KVM_RECEIVE, features::KVM_SEND];
            if kvm.iter().any(|id| self.allows(&meta.id, id))
                && let Some(ref tx) = self.kvm_tx
            {
                let enter = packet::TYPE_KVM_ENTER;
                let sends = |what: &str| {
                    let device = self.devices.get(&meta.id);
                    device.is_some_and(|d| d.outgoing_capabilities.contains(what))
                };
                let _ = tx.send(KvmEvent::PeerReady {
                    ways: Ways {
                        takes_enter: self.peer_accepts_packet(&meta.id, enter),
                        may_control: self.allows(&meta.id, features::KVM_RECEIVE) && sends(enter),
                        // Who has it has it in both lists.
                        is_scaled: sends(packet::TYPE_KVM_SCALED),
                    },
                    device_id: meta.id,
                    peer_ip: meta.addr.ip().to_canonical(),
                    lane_keys: meta.lane_keys,
                    tx: weak_tx,
                    may,
                });
            }
        }

        Some((link_id, is_paired))
    }

    pub fn paired(&self, device_id: &str) -> Option<&DeviceEntry> {
        let device = self.devices.get(device_id);
        // Its yes to us can come before a change there, and ours after it.
        device.filter(|d| d.paired || d.pairing.state() == PairState::AcceptedByPeer)
    }

    /// Before [`Self::remove_link`], if it was not we who ended this link.
    pub fn link_lost(&self, device_id: &str, link_id: u64, is_broken: bool) {
        if let Some(link) = self.paired(device_id).and_then(|d| d.link.as_ref())
            && link.id == link_id
            && let Some(ref tx) = self.ended_tx
        {
            let _ = tx.send((device_id.to_owned(), link.addr, is_broken));
        }
    }

    pub fn remove_link(&mut self, device_id: &str, link_id: u64) {
        self.end_link(device_id, link_id, true);
    }

    /// The links that are cut now.
    pub fn cut_links(&self) -> Vec<u64> {
        let links = self.devices.values().filter_map(|d| d.link.as_ref());
        links.filter(|link| link.is_cut()).map(|l| l.id).collect()
    }

    /// After sleep, or for those that stayed cut. They still look alive here, but the others can have
    /// given them up long ago, or nothing gets there any more.
    /// See [`link::ask_after`].
    pub fn ask_links(&self, quiet: Duration) {
        let links = self.devices.values().filter_map(|d| d.link.as_ref());
        links
            .filter_map(|link| link.asks.as_ref())
            .for_each(|socket| crate::link::ask_after(socket, quiet));
    }

    pub fn end_links(&mut self, is_over: impl Fn(&ActiveLink) -> bool) {
        let linked = |d: &DeviceEntry| {
            let link = d.link.as_ref().filter(|link| is_over(link))?;
            Some((d.id.clone(), link.id))
        };
        let links: Vec<_> = self.devices.values().filter_map(linked).collect();
        for (device_id, link_id) in links {
            if let Some(link) = &self.devices[&device_id].link {
                let _ = link.tx.send(LinkMsg::Close);
            }
            self.link_lost(&device_id, link_id, true);
            self.remove_link(&device_id, link_id);
        }
    }

    fn end_link(&mut self, device_id: &str, link_id: u64, by_itself: bool) {
        let Some(entry) = self.devices.get_mut(device_id) else {
            return;
        };
        if entry.link.as_ref().is_none_or(|l| l.id != link_id) {
            // Link was already replaced by a newer connection.
            return;
        }
        // Else a device could ask again and again.
        if entry.pairing.state() == PairState::RequestedByPeer
            && let Some(address) = entry.peer_addr
        {
            let ip = address.ip().to_canonical();
            self.pair_failures.record(ip, Instant::now());
        }
        // Its yes can be on the way.
        if entry.pairing.state() == PairState::Requested {
            let device = (entry.id.clone(), entry.cert_der.clone());
            self.may_believe.push(device);
        }
        let waits = entry.pairing.state() == PairState::AcceptedByPeer;
        entry.link = None;
        // Our yes, which may still come, saves the address.
        entry.peer_addr = entry.peer_addr.filter(|_| waits);
        entry.incoming_capabilities.clear();
        entry.outgoing_capabilities.clear();
        entry.pairing.on_disconnect();
        info!("disconnected \"{}\" ({})", entry.name, entry.id);

        if !entry.paired && !waits {
            self.devices.remove(device_id);
        }
        self.number_do(|n| n.unlinked(device_id, Instant::now()));
        self.trust.seen(device_id);
        self.changes.mark(changes::DEVICES);
        #[cfg(feature = "notifications")]
        self.notifications.link_lost(device_id);
        #[cfg(feature = "screen")]
        self.tell_screen(ScreenEvent::Link(device_id.to_owned()));
        if let Some(ref tx) = self.clipboard_tx {
            let _ = tx.send(ClipboardEvent::PeersChanged);
        }
        if let Some(ref tx) = self.kvm_tx {
            let _ = tx.send(KvmEvent::LinkLost {
                device_id: device_id.to_owned(),
                may_control: by_itself && self.allows(device_id, features::KVM_SEND),
            });
        }
    }

    /// The user tries again, maybe with the clock put right.
    pub fn forget_clocks(&mut self) {
        for device in self.devices.values_mut() {
            device.no_pairing = None;
        }
        self.changes.mark(changes::DEVICES);
    }

    /// The menus of the file managers show the names.
    pub fn renamed(&self) {
        if let Some(tx) = &self.files_tx {
            let _ = tx.send(FilesEvent::Renamed);
        }
    }

    /// The name of a device for people: the user's own one before the one that it gives itself.
    pub fn shown_name(&self, device_id: &str) -> Option<&str> {
        let trusted = self.trust.get(device_id).map(TrustedDevice::shown_name);
        trusted.or_else(|| self.devices.get(device_id).map(|d| d.name.as_str()))
    }

    /// Also for the links that end with the daemon.
    pub fn save_last_seen(&mut self) {
        for device in self.devices.values().filter(|d| d.link.is_some()) {
            self.trust.seen(&device.id);
        }
        self.trust.save_seen();
    }

    #[expect(
        clippy::too_many_lines,
        reason = "a flat list: one arm for each effect"
    )]
    /// Gives back what is on its way to the disk, if a pairing begins or ends: who asked for that can wait for it.
    pub fn apply_effects(&mut self, device_id: &str, effects: Vec<PairEffect>) -> Option<Saving> {
        if !effects.is_empty() {
            self.changes.mark(changes::DEVICES);
        }
        let mut saving = None;
        let is_new = effects.contains(&PairEffect::SaveTrust);
        let is_changed = is_new || effects.contains(&PairEffect::RemoveTrust);
        let mut our_yes = None;
        for effect in effects {
            match effect {
                PairEffect::Send(pkt) if is_new => our_yes = Some(pkt),
                PairEffect::Send(pkt) => {
                    let link = self.devices.get(device_id).and_then(|d| d.link.as_ref());
                    if let Some(link) = link {
                        let _ = link.tx.send(LinkMsg::Send(pkt));
                    } else {
                        // Only a no can come without a link.
                        self.devices.remove(device_id);
                    }
                }
                PairEffect::MayBelieve => {
                    if let Some(d) = self.devices.get(device_id) {
                        self.may_believe.push((d.id.clone(), d.cert_der.clone()));
                    }
                }
                PairEffect::StartTimer => {
                    if let Some(entry) = self.devices.get_mut(device_id) {
                        entry.no_pairing = None;
                        entry.request_ends = None;
                        // Whoever is asked anew, or asks, must not hear the old no later.
                        let is_it =
                            |d: &(String, Vec<u8>)| d.0 == entry.id && d.1 == entry.cert_der;
                        self.may_believe.retain(|d| !is_it(d));
                        self.pair_timer.notify_one();
                    }
                }
                // The device may do nothing yet, so no module hears of it.
                PairEffect::SaveTrust => {
                    // It may have been paired before, and stand here since then.
                    let follows = self.edge_of(device_id).is_none();
                    if let Some(entry) = self.devices.get_mut(device_id) {
                        entry.paired = true;
                        entry.followed = None;
                        let dev = TrustedDevice {
                            device_id: entry.id.clone(),
                            device_name: entry.name.clone(),
                            device_type: entry.device_type.clone(),
                            protocol_version: entry.protocol_version,
                            cert_pem: der_to_cert_pem(&entry.cert_der),
                            cert_der: entry.cert_der.clone(),
                            paired_at: packet::now_secs(),
                            last_address: entry.peer_addr.and_then(local_ipv4),
                            allow: Some(Vec::new()),
                            label: None,
                            colour: None,
                            own_colour: None,
                            is_mac: None,
                            own_keys: true,
                            last_seen: None,
                            follows,
                            always_sees: None,
                            last_look: None,
                            #[cfg(feature = "screen")]
                            last_look_for: None,
                            #[cfg(feature = "screen")]
                            last_look_name: None,
                        };
                        let number = self.next_link_id; // each is used once
                        self.next_link_id += 1;
                        self.new_pairings.insert(device_id.to_owned(), number);
                        let (done, told) = saving::told_later();
                        saving = Some(told);
                        let pairing = NewPairing {
                            device_id: device_id.to_owned(),
                            number,
                            our_yes: our_yes.take(),
                            saving: self.trust.keep(dev),
                            done,
                        };
                        if let Some(tx) = &self.paired_tx {
                            let _ = tx.send(pairing);
                        }
                    }
                }
                PairEffect::RemoveTrust => {
                    if let Some(entry) = self.devices.get_mut(device_id) {
                        entry.paired = false;
                        (entry.numbered, entry.setup) = (None, None);
                        if let Some(ref mut link) = entry.link {
                            link.listed = None;
                            link.may_drive = None;
                        }
                    }
                    self.new_pairings.remove(device_id);
                    saving = Some(self.trust.remove(device_id));
                    // On the same link it may pair by the number again.
                    let linked = self.devices.get(device_id);
                    if linked.is_some_and(|d| d.link.is_some() && d.names_number()) {
                        self.number_do(|n| n.linked(device_id, false));
                    }
                    self.unpaired.notify_one();
                    self.take_away(
                        device_id,
                        &[
                            features::NOTIFICATIONS_RECEIVE,
                            features::FILES_RECEIVE,
                            features::FILES_SEND,
                        ],
                    );
                    if let Some(ref tx) = self.clipboard_tx {
                        let _ = tx.send(ClipboardEvent::PeersChanged);
                    }
                    if let Some(ref tx) = self.kvm_tx {
                        let _ = tx.send(KvmEvent::LinkLost {
                            device_id: device_id.to_owned(),
                            may_control: false,
                        });
                    }
                    #[cfg(feature = "screen")]
                    self.tell_screen(ScreenEvent::Link(device_id.to_owned()));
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
                PairEffect::ClocksDiffer => {
                    if let Some(entry) = self.devices.get_mut(device_id) {
                        entry.no_pairing = Some("clock");
                    }
                }
                PairEffect::LogInfo(msg) => info!("{msg}"),
                PairEffect::LogDebug(msg) => debug!("{msg}"),
            }
        }
        if is_changed {
            self.taken_changed(); // one that is not paired holds no edge
        }
        saving
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one arm for each kind of packet, and the gate between them"
    )]
    pub fn handle_packet(
        &mut self,
        device_id: &str,
        link_id: u64,
        pkt: Packet,
        room: Option<OwnedSemaphorePermit>,
    ) {
        let Some((name, is_paired, peer_ip, peer_cert_der)) =
            self.devices.get(device_id).and_then(|d| {
                if d.link.as_ref().is_none_or(|l| l.id != link_id) {
                    return None;
                }
                Some((
                    d.name.clone(),
                    d.paired,
                    d.peer_addr.map(|a| a.ip().to_canonical()),
                    d.cert_der.clone(),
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
                // Between two that know the number, only the number pairs. A no still ends a pairing.
                if wants_pair
                    && let Some(entry) = self.devices.get(device_id)
                    && entry.names_number()
                {
                    debug!("{device_id} pairs only by the number");
                    if let Some(link) = &entry.link {
                        let _ = link.tx.send(LinkMsg::Send(Packet::pair_reject()));
                    }
                    return;
                }
                let ts = pkt.body_i64("timestamp");
                let locked =
                    peer_ip.is_some_and(|ip| self.pair_failures.locked(ip, Instant::now()));
                let our_spki = self.our_spki.clone();
                let peer_spki = tls::cert_spki_der(&peer_cert_der);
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
                #[cfg(feature = "screen")]
                if effects.contains(&PairEffect::RemoveTrust) {
                    self.trust.ended_there(device_id);
                }
                self.apply_effects(device_id, effects);
            }
            kind if kind.starts_with(number::PREFIX) => {
                let key = tls::cert_spki_der(&peer_cert_der);
                self.number_do(|n| n.packet(device_id, &pkt, &key, Instant::now()));
            }
            _ if !is_paired => {
                debug!(
                    "dropping packet {} from unpaired device {device_id}",
                    pkt.packet_type
                );
                // It may believe that we are paired. KDE Connect answers the same.
                if let Some(entry) = self.devices.get_mut(device_id)
                    && entry.pairing.state() == PairState::NotPaired
                    && let Some(link) = &mut entry.link
                    && !std::mem::replace(&mut link.told, true)
                {
                    let _ = link.tx.send(LinkMsg::Send(Packet::pair_reject()));
                }
            }
            packet::TYPE_PING => {
                if let Some(entry) = self.devices.get_mut(device_id) {
                    entry.pings_received += 1;
                    self.changes.mark(changes::DEVICES);
                    info!("ping from \"{}\" ({})", entry.name, entry.id);
                }
            }
            packet::TYPE_COLOUR => self.on_colour(device_id, &pkt),
            other if other.starts_with(packet::SETUP_PREFIX) => self.on_setup(device_id, &pkt),
            // The gate for all that comes in. Also the packets of a feature that we do not have.
            other if !self.may_receive(device_id, other) => {
                debug!("dropping packet {other} from {device_id}: not allowed");
            }
            packet::TYPE_KVM_PLACE => self.on_place(device_id, &pkt),
            packet::TYPE_CLIPBOARD => {
                if let Some(content) = pkt.body_str("content") {
                    debug!(
                        "clipboard: received {} bytes from {device_id}",
                        content.len()
                    );
                    if let Some(ref tx) = self.clipboard_tx {
                        let _ = tx.send(ClipboardEvent::Incoming {
                            device_id: device_id.to_owned(),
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
                            device_id: device_id.to_owned(),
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
            packet::TYPE_SHARE
            | packet::TYPE_SHARE_UPDATE
            | packet::TYPE_FOLDER
            | packet::TYPE_REST => {
                if let (Some(tx), Some(peer_ip)) = (&self.files_tx, peer_ip) {
                    let device = self.devices.get(device_id);
                    let lists =
                        |name| device.is_some_and(|d| d.outgoing_capabilities.contains(name));
                    let _ = tx.send(FilesEvent::Packet {
                        device_id: device_id.to_owned(),
                        peer_ip,
                        packet: pkt,
                        at: Instant::now(),
                        is_awaited: lists(packet::TYPE_SAVED),
                        has_job: lists(packet::TYPE_REST),
                    });
                } else {
                    debug!("files: ignoring a packet from {device_id}, files are off");
                }
            }
            #[cfg(feature = "notifications")]
            packet::TYPE_NOTIFICATION => {
                let is_phone = self.peer_accepts_packet(device_id, packet::TYPE_NOTIFICATION_REPLY);
                self.notifications
                    .on_packet(device_id, peer_ip, peer_cert_der, is_phone, pkt);
            }
            other if other.starts_with(packet::KVM_PREFIX) => {
                #[cfg(feature = "drag")]
                if other == packet::TYPE_KVM_PING
                    && pkt.body_i64("files") > Some(0)
                    && let Some(tx) = &self.files_tx
                {
                    let _ = tx.send(FilesEvent::Dropped(device_id.to_owned()));
                }
                if let Some(ref tx) = self.kvm_tx {
                    let _ = tx.send(KvmEvent::IncomingPacket {
                        device_id: device_id.to_owned(),
                        packet: pkt,
                        at: Instant::now(),
                        room,
                    });
                }
            }
            #[cfg(feature = "screen")]
            packet::TYPE_SCREEN_LOOK | packet::TYPE_SCREEN_SHOW => {
                self.tell_screen(ScreenEvent::Packet(device_id.to_owned(), link_id, pkt));
            }
            _ => {}
        }
    }

    /// Tells a paired device the colour of this computer, if it knows the packet.
    fn tell_colour(&self, device_id: &str) {
        let colour = self.features.stored().colour;
        self.send_to_peer_if_capable(device_id, &colour.packet());
    }

    fn on_colour(&mut self, device_id: &str, pkt: &Packet) {
        let Some(own) = Colour::read(&pkt.body) else {
            debug!("ignoring a colour from {device_id} that we do not know");
            return;
        };
        let is_mac = pkt.body.get("mac").and_then(Value::as_bool);
        let now = (Some(own), is_mac);
        let is_new = |device: &TrustedDevice| (device.own_colour, device.is_mac) != now;
        if !self.trust.get(device_id).is_some_and(is_new) {
            return;
        }
        let Some(entry) = self.devices.get_mut(device_id) else {
            return;
        };
        if !counts(&mut entry.colours) {
            debug!("ignoring a colour from {device_id}: too many");
            return;
        }
        self.set_own_colour(device_id, Some(own), is_mac);
        // It may have dropped ours, before its user said yes. What is not new gets no answer, so this ends.
        self.tell_colour(device_id);
    }

    /// A new pairing is on the disk. If it is not, it ends on both sides: we would not know it after a restart, and the other
    /// computer would still believe in it.
    fn is_saved(&mut self, device_id: &str, number: u64, our_yes: Option<Packet>, is_saved: bool) {
        // Else it was unpaired meanwhile.
        if self.new_pairings.get(device_id) != Some(&number) {
            return;
        }
        self.new_pairings.remove(device_id);
        if !is_saved && let Some(entry) = self.devices.get_mut(device_id) {
            warn!("the pairing with {device_id} could not be saved, so it ends");
            // The one that typed waits for our `end`.
            if entry.numbered.is_some_and(|n| !n.typed_here)
                && let Some(link) = &entry.link
            {
                let _ = link.tx.send(LinkMsg::Send(number::end("not_saved", None)));
            }
            entry.no_pairing = Some("not_saved");
            let no = entry.pairing.cmd_unpair(&entry.name, device_id);
            drop(self.apply_effects(device_id, no.unwrap_or_default()));
            return;
        }
        let device = self.devices.get(device_id);
        let numbered = device.and_then(|d| d.numbered);
        let link = device.and_then(|d| d.link.as_ref());
        if let (Some(yes), Some(link)) = (our_yes, link) {
            let _ = link.tx.send(LinkMsg::Send(yes));
        }
        if let Some(numbered) = numbered {
            self.begin_setup(device_id, numbered);
        }
        self.tell_colour(device_id);
    }

    /// Keeps what a paired device told, or that it tells none.
    fn set_own_colour(&mut self, device_id: &str, own: Option<Colour>, is_mac: Option<bool>) {
        let device = self.trust.get(device_id);
        let Some(mut device) = device
            .filter(|d| (d.own_colour, d.is_mac) != (own, is_mac))
            .cloned()
        else {
            return;
        };
        (device.own_colour, device.is_mac) = (own, is_mac);
        self.trust.remember(device);
        self.changes.mark(changes::DEVICES);
        self.coloured.notify_one();
    }

    /// What this computer takes instead of `ours`, see [`Colour::gives_way`].
    pub fn other_colour(&self, ours: Colour) -> Option<Colour> {
        let theirs = self
            .trust
            .iter()
            .filter_map(|device| match device.own_colour {
                Some(own) => Some((device.device_id.as_str(), own)),
                None => device.colour.map(colour::here),
            });
        ours.gives_way(&self.our_id, &theirs.collect::<Vec<_>>())
    }

    fn may_receive(&self, device_id: &str, packet_type: &str) -> bool {
        let device = self.trust.get(device_id);
        device.is_some_and(|device| self.features.may_receive(device, packet_type))
    }

    /// The time begins for each pairing that waits for a yes and has none yet, and what is over
    /// ends: all of them if `limit` is `None`. Returns the first end, to ask again then.
    pub fn end_requests(&mut self, limit: Option<Duration>) -> Option<Instant> {
        let now = Instant::now();
        let (mut over, mut first) = (Vec::new(), None);
        for d in self.devices.values_mut() {
            let times = match d.pairing.state() {
                PairState::NotPaired | PairState::Paired => continue,
                // Our user has to go to the other computer and back.
                PairState::AcceptedByPeer => 4,
                PairState::Requested | PairState::RequestedByPeer => 1,
            };
            let ends = limit.map_or(now, |limit| {
                *d.request_ends.get_or_insert(now + times * limit)
            });
            first = Some(first.map_or(ends, |first: Instant| first.min(ends)));
            if ends <= now {
                over.push((d.id.clone(), d.pairing.on_timeout()));
            }
        }
        for (id, effects) in over {
            self.apply_effects(&id, effects);
        }
        if let Some(ends) = self.number.ends() {
            let fx = self.number.timeout(now);
            if fx.is_empty() {
                first = Some(first.map_or(ends, |first: Instant| first.min(ends)));
            } else {
                self.number_apply(fx);
                self.changes.mark(changes::DEVICES);
            }
        }
        first
    }

    /// Does what the machine of the number asks for.
    fn number_apply(&mut self, effects: Vec<number::Do>) {
        let mut saving = None;
        for effect in effects {
            match effect {
                number::Do::Send(id, packet) => {
                    if let Some(link) = self.devices.get(&id).and_then(|d| d.link.as_ref()) {
                        let _ = link.tx.send(LinkMsg::Send(packet));
                    }
                }
                number::Do::Paired {
                    id,
                    typed_here,
                    end,
                } => {
                    let Some(entry) = self.devices.get_mut(&id) else {
                        continue;
                    };
                    entry.numbered = Some(Numbered {
                        at: Instant::now(),
                        typed_here,
                    });
                    // Our `end` goes out once it is saved.
                    let mut effects: Vec<_> = end.map(PairEffect::Send).into_iter().collect();
                    effects.extend(entry.pairing.by_number(&entry.name, &id));
                    saving = self.apply_effects(&id, effects);
                }
                number::Do::Answer(answer) => {
                    if let Some(tx) = self.number_answer.take() {
                        let _ = tx.send(answer.map(|()| saving.take()));
                    }
                }
            }
        }
    }

    /// Gives the machine of the number something to do. The timer hears of a try that begins.
    pub fn number_do(&mut self, what: impl FnOnce(&mut Number) -> Vec<number::Do>) {
        let (had, seen) = (self.number.ends(), self.number.seen());
        let fx = what(&mut self.number);
        // A device that repeats itself wakes nobody.
        if !fx.is_empty() || self.number.seen() != seen {
            self.changes.mark(changes::DEVICES);
        }
        self.number_apply(fx);
        if had.is_none() && self.number.ends().is_some() {
            self.pair_timer.notify_one();
        }
    }

    pub fn list_devices_json(&self) -> Vec<Value> {
        let mut items: Vec<&DeviceEntry> = Vec::new();
        for new in self.devices.values() {
            // A `sort_by` for this short list would make the program 7 KB larger.
            let at = items.partition_point(|d| (&d.name, &d.id) < (&new.name, &new.id));
            items.insert(at, new);
        }
        items.into_iter().map(|d| self.device_json(d)).collect()
    }

    pub fn device_json(&self, d: &DeviceEntry) -> Value {
        let addr = d
            .peer_addr
            .map(|a| format!("{}:{}", a.ip().to_canonical(), a.port()));
        let mut entry = json!({
            "id": d.id,
            "name": d.name,
            "type": d.device_type,
            "paired": d.paired,
            "connected": d.is_connected(),
            "address": addr,
            "pair_state": d.pairing.state().as_str(),
            "verification": d.pairing.pending_code(),
            "pings_received": d.pings_received,
        });
        if d.link.is_some() {
            let there = features::allowed_there(&d.incoming_capabilities, &d.outgoing_capabilities);
            entry["theyAllow"] = json!(there);
            // A phone and KDE Connect cannot. The window says so before somebody chooses one.
            entry["takesFolders"] = json!(d.incoming_capabilities.contains(packet::TYPE_FOLDER));
        }
        let waits = d.pairing.pending_code().and(d.request_ends);
        if let Some(ends) = waits {
            entry["expiresIn"] = json!(ends.duration_since(Instant::now()).as_secs());
        }
        if let Some(why) = d.no_pairing {
            entry["why"] = json!(why);
        }
        if let Some(ready) = self.number.is_ready(&d.id) {
            entry["ready"] = json!(ready);
        }
        if let Some(device) = self.trust.get(&d.id) {
            entry["features"] = self.features.of_device(device);
            entry["offers"] = json!(self.features.offers(device));
            entry["label"] = json!(device.label);
            entry["colour"] = json!(device.shown_colour());
            if device.own_colour.is_some() {
                entry["ownColour"] = json!(true);
            }
            entry["mac"] = json!(device.is_mac);
            if device.always_sees.is_some() {
                entry["screenAlways"] = json!(true);
            }
            #[cfg(feature = "screen")]
            if let Some(at) = device.last_look {
                entry["lastLook"] = json!(at);
                if let Some(seconds) = device.last_look_for {
                    entry["lastLookFor"] = json!(seconds);
                }
            }
            entry["setup"] = self.setup_json(d.setup.as_deref());
            entry["pairedAt"] = json!(device.paired_at);
            entry["lastSeen"] = json!(device.last_seen);
        }
        entry
    }

    pub fn our_spki(&self) -> &[u8] {
        &self.our_spki
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tokio::sync::mpsc::{UnboundedReceiver, error::TryRecvError, unbounded_channel};

    use super::*;
    use crate::features::FEATURES;
    use crate::identity;
    use crate::trust::tests::device;

    const ID: &str = "0123456789abcdef0123456789abcdef";
    /// One of the examples in books, which no computer has.
    const NOWHERE: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 1716);

    #[cfg(feature = "clipboard")]
    #[test]
    fn a_copy_calls_only_computers_that_may_get_it() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ours = identity::load_or_create(&tmp.path().join("a"), &tmp.path().join("b"));
        let mut trust = TrustStore::load(tmp.path()).expect("load");
        let [may, may_not, phone] = ["1", "2", "3"].map(|id| id.repeat(32));
        let clipboard: &[&str] = &["clipboard"];
        for (id, kind, allow) in [
            (&may, "laptop", clipboard),
            (&may_not, "laptop", &[]),
            (&phone, "phone", clipboard),
        ] {
            let mut device = device(id, allow);
            device.device_type = kind.to_owned();
            trust.keep(device).wait().expect("save");
        }
        let registry = Registry::new(trust, &ours.expect("identity"), Rc::default());
        registry.want_for_copy();
        assert_eq!(registry.changes.wanted.devices.take(), [may].into());
        registry.want(|device| device.device_id == phone);
        assert_eq!(registry.changes.wanted.devices.take(), [phone].into());
    }

    /// A linked device that lists every type, and all that hears of its packets.
    struct Probe {
        registry: Registry,
        link: UnboundedReceiver<LinkMsg>,
        clipboard: UnboundedReceiver<ClipboardEvent>,
        files: UnboundedReceiver<FilesEvent>,
        kvm: UnboundedReceiver<KvmEvent>,
        #[cfg(feature = "screen")]
        screen: UnboundedReceiver<ScreenEvent>,
        tmp: tempfile::TempDir,
    }

    impl Probe {
        fn new(allow: &[&str]) -> Self {
            Self::that_sends(HashSet::new(), allow)
        }

        fn that_sends(outgoing_capabilities: HashSet<String>, allow: &[&str]) -> Self {
            let tmp = tempfile::tempdir().expect("tempdir");
            let ours = identity::load_or_create(&tmp.path().join("a"), &tmp.path().join("b"));
            let ours = ours.expect("identity");
            let mut trust = TrustStore::load(tmp.path()).expect("load");
            trust.keep(device(ID, allow)).wait().expect("save");
            let mut registry = Registry::new(trust, &ours, Rc::default());
            let (clipboard_tx, clipboard) = unbounded_channel();
            registry.set_clipboard_tx(clipboard_tx);
            let (files_tx, files) = unbounded_channel();
            registry.set_files_tx(Some(files_tx));
            let (kvm_tx, kvm) = unbounded_channel();
            registry.set_kvm_tx(kvm_tx);
            #[cfg(feature = "screen")]
            let screen = {
                let (screen_tx, screen) = unbounded_channel();
                registry.set_screen_tx(screen_tx);
                screen
            };
            #[cfg(feature = "notifications")]
            {
                let config = tls::build_client_config(ours.cert_der, ours.key_der);
                let config = config.expect("config");
                registry.notifications.turn_on(config);
            }
            let (tx, link) = unbounded_channel();
            let types = FEATURES.iter().flat_map(|f| f.outgoing);
            let meta = LinkMeta {
                incoming_capabilities: types.map(|t| (*t).to_owned()).collect(),
                outgoing_capabilities,
                ..LinkMeta::example(ID, registry.capabilities_for(&[]))
            };
            registry.add_link(meta, tx).expect("accepted");
            Self {
                registry,
                link,
                clipboard,
                files,
                kvm,
                #[cfg(feature = "screen")]
                screen,
                tmp,
            }
        }

        /// How much the modules heard since the last call.
        fn heard(&mut self) -> usize {
            fn count<T>(events: &mut UnboundedReceiver<T>) -> usize {
                let all = std::iter::from_fn(|| match events.try_recv() {
                    Ok(_) => Some(()),
                    Err(TryRecvError::Empty) => None,
                    Err(e) => panic!("{e}"),
                });
                all.count()
            }
            let all = count(&mut self.clipboard) + count(&mut self.files) + count(&mut self.kvm);
            #[cfg(feature = "screen")]
            let all = all + count(&mut self.screen);
            #[cfg(feature = "notifications")]
            let all = {
                let items = self.registry.notifications.status(false)["items"].clone();
                self.registry.notifications.forget(ID);
                all + items.as_array().expect("items").len()
            };
            let told = self
                .registry
                .devices
                .get_mut(ID)
                .and_then(|d| d.told.take());
            all + usize::from(told.is_some())
        }

        /// Whether a link ended, and by itself.
        #[cfg(all(feature = "kvm", feature = "clipboard", target_os = "linux"))]
        fn lost(&mut self) -> Option<bool> {
            let events = std::iter::from_fn(|| self.kvm.try_recv().ok());
            let mut lost = events.filter_map(|event| match event {
                KvmEvent::LinkLost { may_control, .. } => Some(may_control),
                _ => None,
            });
            lost.next()
        }

        fn hears(&mut self, packet_type: &str) -> bool {
            self.heard();
            // Enough for each module to take it.
            let body = json!({ "content": "x", "id": "1", "title": "t", "edge": "left" });
            let body = body.as_object().expect("an object").clone();
            let link_id = self.registry.devices[ID].link.as_ref().expect("a link").id;
            let packet = Packet::new(packet_type, body);
            self.registry.handle_packet(ID, link_id, packet, None);
            self.heard() > 0
        }
    }

    #[test]
    fn only_the_newest_pairing_hears_of_its_save() {
        let mut probe = Probe::new(&[]);
        let registry = &mut probe.registry;
        let (tx, mut new) = unbounded_channel();
        registry.paired_tx = Some(tx);
        let mut pair = |registry: &mut Registry| {
            let yes = PairEffect::Send(Packet::pair_accept());
            drop(registry.apply_effects(ID, vec![yes, PairEffect::SaveTrust]));
            let pairing: NewPairing = new.try_recv().expect("a pairing");
            (pairing.number, pairing.our_yes)
        };
        let (first, first_yes) = pair(registry);
        drop(registry.apply_effects(ID, vec![PairEffect::RemoveTrust]));
        let (second, second_yes) = pair(registry);
        while probe.link.try_recv().is_ok() {}

        // The first could not be saved, and has been over for long.
        registry.is_saved(ID, first, first_yes, false);
        assert!(registry.trust.get(ID).is_some() && registry.devices[ID].paired);
        assert!(probe.link.try_recv().is_err(), "a yes or no too early");
        registry.is_saved(ID, second, second_yes, true);
        let sent = probe.link.try_recv().expect("our yes");
        assert!(matches!(sent, LinkMsg::Send(p) if p.packet_type == packet::TYPE_PAIR));
    }

    /// A pairing by the number: our `end` goes out only once it is saved, or `not_saved` if it cannot be; and only then
    /// choosing for both begins, with the side where it was typed.
    #[test]
    fn a_pairing_by_the_number_tells_nothing_before_it_is_saved() {
        for (typed_here, is_saved) in [(false, true), (true, true), (false, false)] {
            let mut probe = Probe::new(&[]);
            let registry = &mut probe.registry;
            drop(registry.apply_effects(ID, vec![PairEffect::RemoveTrust]));
            let (tx, mut new) = unbounded_channel();
            registry.paired_tx = Some(tx);
            while probe.link.try_recv().is_ok() {}
            let end = (!typed_here).then(|| number::end("paired", Some(&[1; 32])));
            let id = ID.to_owned();
            registry.number_do(|_| {
                vec![number::Do::Paired {
                    id,
                    typed_here,
                    end,
                }]
            });
            let entry = &registry.devices[ID];
            assert!(entry.paired);
            assert_eq!(entry.numbered.map(|n| n.typed_here), Some(typed_here));
            assert!(probe.link.try_recv().is_err(), "nothing before it is saved");
            assert!(entry.setup.is_none());
            let pairing = new.try_recv().expect("a pairing");
            registry.is_saved(ID, pairing.number, pairing.our_yes, is_saved);
            let sent = std::iter::from_fn(|| probe.link.try_recv().ok());
            let sent: Vec<_> = sent
                .filter_map(|msg| match msg {
                    LinkMsg::Send(p) if p.packet_type == number::END => {
                        p.body_str("why").map(str::to_owned)
                    }
                    _ => None,
                })
                .collect();
            let why = match (typed_here, is_saved) {
                (true, _) => vec![],
                (false, true) => vec!["paired".to_owned()],
                (false, false) => vec!["not_saved".to_owned()],
            };
            assert_eq!(sent, why, "{typed_here} {is_saved}");
            let setup = registry.setup_json(registry.devices[ID].setup.as_deref());
            let begins = is_saved && crate::setup::HAS;
            assert_eq!(setup["asks_here"].as_bool(), begins.then_some(typed_here));
        }
    }

    /// It knows the number if it names it in one of its two lists.
    #[test]
    fn who_names_the_number_in_one_list_knows_it() {
        assert!(!DeviceEntry::new(ID, &[], false).names_number());
        for incoming in [true, false] {
            let mut entry = DeviceEntry::new(ID, &[], false);
            let list = match incoming {
                true => &mut entry.incoming_capabilities,
                false => &mut entry.outgoing_capabilities,
            };
            list.insert(number::CAPABILITY.to_owned());
            assert!(entry.names_number(), "{incoming}");
        }
    }

    #[test]
    fn a_pairing_by_the_number_begins_the_setup_once_it_is_saved() {
        let mut probe = Probe::new(&[]);
        let registry = &mut probe.registry;
        let (tx, mut new) = unbounded_channel();
        registry.paired_tx = Some(tx);
        let numbered = Numbered {
            at: Instant::now(),
            typed_here: true,
        };
        for is_saved in [false, true] {
            drop(registry.apply_effects(ID, vec![PairEffect::RemoveTrust]));
            drop(registry.apply_effects(ID, vec![PairEffect::SaveTrust]));
            registry.devices.get_mut(ID).expect("listed").numbered = Some(numbered);
            let pairing: NewPairing = new.try_recv().expect("a pairing");
            registry.is_saved(ID, pairing.number, None, is_saved);
            let begins = is_saved && crate::setup::HAS;
            assert_eq!(registry.devices[ID].setup.is_some(), begins);
        }
        // Unpaired, it is forgotten.
        drop(registry.apply_effects(ID, vec![PairEffect::RemoveTrust]));
        assert_eq!(registry.devices[ID].numbered, None);
        assert!(registry.devices[ID].setup.is_none());
    }

    #[test]
    fn new_colours_are_counted_for_a_minute() {
        let mut probe = Probe::new(&[]);
        let link_id = probe.registry.devices[ID].link.as_ref().expect("a link").id;
        let counts = |probe: &mut Probe, name: &'static str| {
            let packet = Colour { name, picked: true }.packet();
            probe.registry.handle_packet(ID, link_id, packet, None);
            probe.registry.trust.get(ID).expect("paired").shown_colour() == Some(name)
        };
        // The same once more is nothing new.
        assert!((0..100).all(|_| counts(&mut probe, "sky")));
        for i in 1..MAX_COLOURS {
            assert!(
                counts(&mut probe, ["sky", "plum"][usize::from(i % 2)]),
                "{i}"
            );
        }
        assert!(!counts(&mut probe, "leaf") && !counts(&mut probe, "coral"));
        // The minute is over.
        let entry = probe.registry.devices.get_mut(ID).expect("listed");
        let (since, _) = entry.colours.expect("counted");
        entry.colours = Some((since.checked_sub(COLOUR_TIME).expect("a time"), MAX_COLOURS));
        assert!(counts(&mut probe, "leaf") && counts(&mut probe, "coral"));

        // What is picked here for it does not count beside what it tells.
        let mut device = probe.registry.trust.get(ID).expect("paired").clone();
        device.colour = Some("sky");
        probe.registry.trust.keep(device).wait().expect("save");
        let ours = |name| Colour {
            name,
            picked: false,
        };
        assert_eq!(probe.registry.other_colour(ours("sky")), None);
        assert!(probe.registry.other_colour(ours("coral")).is_some());
    }

    #[test]
    fn a_place_follows_only_so_often() {
        for (asks, most, time) in [(false, 6, 60), (true, 3, 600)] {
            let mut probe = Probe::new(&[features::KVM_SEND]);
            let mut device = probe.registry.trust.get(ID).expect("paired").clone();
            device.follows = true;
            probe.registry.trust.keep(device).wait().expect("save");
            let now = Instant::now();
            assert_eq!(
                probe.registry.next_move(asks, now),
                Err(None),
                "nothing was told"
            );
            // A build without the mouse neither takes the word nor keeps it.
            let is_built = cfg!(feature = "kvm");
            assert_eq!(probe.hears(packet::TYPE_KVM_PLACE), is_built);
            if !is_built {
                return;
            }
            let told = Told {
                edge: Some("left"),
                chosen: true,
                taken: Taken::default(),
            };
            probe.registry.devices.get_mut(ID).expect("listed").told = Some(told);
            for _ in 0..most {
                assert!(probe.registry.next_move(asks, Instant::now()).is_ok());
                probe.registry.has_followed(ID, asks);
            }
            let later = probe.registry.next_move(asks, Instant::now());
            let at = later.expect_err("too often").expect("a time");
            assert!(at >= now + Duration::from_secs(time));
            assert!(probe.registry.next_move(asks, at).is_ok());
        }
    }

    #[test]
    fn devices_are_listed_by_name_and_then_by_id() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ours = identity::load_or_create(&tmp.path().join("a"), &tmp.path().join("b"));
        let mut trust = TrustStore::load(tmp.path()).expect("load");
        for (id, name) in [("4", "b"), ("1", "c"), ("3", "a"), ("2", "b"), ("5", "a")] {
            let mut device = device(&id.repeat(32), &[]);
            name.clone_into(&mut device.device_name);
            trust.keep(device).wait().expect("save");
        }
        let registry = Registry::new(trust, &ours.expect("identity"), Rc::default());
        let list = registry.list_devices_json();
        let ids = list.iter().map(|d| &d["id"].as_str().expect("an ID")[..1]);
        assert_eq!(ids.collect::<String>(), "35241");
    }

    /// Every type of every feature, both ways: with all other features it does not pass, and with
    /// only its own one it does. A new feature is in here by itself. Only `drag` sends what one that it
    /// needs may send as well, so it looks at its own right in `Files::send_dragged`. `swap-control` lets nothing pass: it
    /// is only about our keys.
    #[tokio::test(flavor = "current_thread")]
    async fn nothing_passes_that_is_not_allowed() {
        // Notifications ask the phone again from a task.
        let local = tokio::task::LocalSet::new();
        let _in_it = local.enter();
        let has_types =
            |f: &&features::Feature| f.built && !f.global && f.id != features::SWAP_CONTROL;
        for feature in FEATURES.iter().filter(has_types) {
            let id = feature.id;
            assert!(
                !feature.incoming.is_empty() || !feature.outgoing.is_empty(),
                "{id} has no packet types, so the gate cannot hold anything back"
            );
            let others = FEATURES.iter().map(|f| f.id).filter(|other| *other != id);
            let others: Vec<&str> = others.collect();
            let only: Vec<&str> = feature.needs.iter().copied().chain([id]).collect();
            for (allow, passes) in [(&[][..], false), (&others, false), (&only, true)] {
                let mut probe = Probe::new(allow);
                // Either of the two sends and takes the place.
                let kvm = [features::KVM_SEND, features::KVM_RECEIVE];
                let is_kvm = kvm.contains(&id) && kvm.iter().any(|id| allow.contains(id));
                let shared = [packet::TYPE_KVM_PLACE, packet::TYPE_KVM_SCALED];
                let is_place = |t: &str| is_kvm && shared.contains(&t);
                // Two are only names in the lists, and nobody hears them.
                let names = [packet::TYPE_SAVED, packet::TYPE_KVM_SCALED];
                let heard = |t: &&&str| !names.contains(*t);
                for packet_type in feature.incoming.iter().filter(heard) {
                    let passes = passes || is_place(packet_type);
                    let hears = probe.hears(packet_type);
                    assert_eq!(hears, passes, "{packet_type} in, with {allow:?}");
                }
                for packet_type in feature.outgoing {
                    let is_shared =
                        id == features::FILES_DRAG && allow.contains(&features::FILES_SEND);
                    let passes = passes || is_shared || is_place(packet_type);
                    let may = probe.registry.may_send(ID, packet_type);
                    assert_eq!(may, passes, "{packet_type} out, with {allow:?}");
                    // Nobody hears "sent" for what the link would drop.
                    while probe.link.try_recv().is_ok() {}
                    let packet = Packet::new(*packet_type, serde_json::Map::new());
                    let sent = probe.registry.send_to_peer_if_capable(ID, &packet);
                    assert_eq!((sent, probe.link.try_recv().is_ok()), (passes, passes));
                    let peers = probe.registry.capable_peers(packet_type).len();
                    assert_eq!(peers, usize::from(passes));
                }
            }
        }
        let all: Vec<&str> = FEATURES.iter().map(|f| f.id).collect();
        let mut probe = Probe::new(&all);
        for unknown in ["kdeconnect.runcommand.request", "deskweave.kvm.new"] {
            assert!(!probe.hears(unknown) && !probe.registry.may_send(ID, unknown));
        }

        // With every right, but the device does not list the type, or is not paired any more.
        while probe.link.try_recv().is_ok() {}
        let goes = |probe: &mut Probe, packet_type: &str| {
            let packet = Packet::new(packet_type, serde_json::Map::new());
            let sent = probe.registry.send_to_peer_if_capable(ID, &packet);
            assert_eq!(probe.link.try_recv().is_ok(), sent, "{packet_type}");
            sent
        };
        let built = FEATURES.iter().filter(|f| f.built && !f.global);
        let types: Vec<&str> = built.flat_map(|f| f.outgoing).copied().collect();
        for packet_type in &types {
            assert!(goes(&mut probe, packet_type), "{packet_type}");
            let entry = probe.registry.devices.get_mut(ID).expect("listed");
            entry.incoming_capabilities.remove(*packet_type);
            assert!(!goes(&mut probe, packet_type), "{packet_type} not listed");
            let entry = probe.registry.devices.get_mut(ID).expect("listed");
            entry
                .incoming_capabilities
                .insert((*packet_type).to_owned());
        }
        probe.registry.trust.remove(ID).wait().expect("removed");
        for packet_type in types {
            assert!(!goes(&mut probe, packet_type), "{packet_type} not paired");
        }
    }

    #[cfg(feature = "kvm")]
    #[test]
    fn only_a_device_that_may_use_the_lane_gets_one() {
        for (allow, has_lane) in [
            (&["clipboard", "files-receive"][..], false),
            (&["kvm-receive"], true),
            (&["kvm-send"], true),
        ] {
            let mut probe = Probe::new(allow);
            let ready = probe.kvm.try_recv();
            let is_ready = matches!(ready, Ok(KvmEvent::PeerReady { .. }));
            assert_eq!(is_ready, has_lane, "{allow:?}");
        }
    }

    /// The desktop is asked only for somebody who can use the answer.
    #[cfg(feature = "kvm")]
    #[test]
    fn only_a_device_with_the_right_and_the_means_may_control_this_computer() {
        for (allow, speaks_it, may) in [
            (&["kvm-receive", "kvm-send"][..], true, true),
            (&["kvm-receive"], true, true),
            (&["kvm-send"], true, false),
            // A phone.
            (&["kvm-receive"], false, false),
        ] {
            let sends = speaks_it.then(|| packet::TYPE_KVM_ENTER.to_owned());
            let mut probe = Probe::that_sends(sends.into_iter().collect(), allow);
            let Ok(KvmEvent::PeerReady { ways, .. }) = probe.kvm.try_recv() else {
                panic!("not ready")
            };
            assert_eq!(ways.may_control, may, "{allow:?} {speaks_it}");
        }
    }

    /// An older Weave does not name it.
    #[cfg(feature = "kvm")]
    #[test]
    fn steps_count_scaled_pixels_only_with_a_device_that_says_so() {
        for allow in ["kvm-receive", "kvm-send"] {
            for (name, is_scaled) in [
                (packet::TYPE_KVM_SCALED, true),
                (packet::TYPE_KVM_ENTER, false),
            ] {
                let mut probe = Probe::that_sends([name.to_owned()].into(), &[allow]);
                let Ok(KvmEvent::PeerReady { ways, .. }) = probe.kvm.try_recv() else {
                    panic!("not ready")
                };
                assert_eq!(ways.is_scaled, is_scaled, "{allow} {name}");
            }
        }
    }

    /// The module looks at the announcement when the link is gone already.
    #[cfg(feature = "files")]
    #[test]
    fn an_announcement_says_itself_what_its_sender_can_do() {
        let (saved, rest) = (packet::TYPE_SAVED, packet::TYPE_REST);
        for lists in [vec![], vec![saved], vec![saved, rest]] {
            let sends = lists.iter().map(|&name| name.to_owned()).collect();
            let mut probe = Probe::that_sends(sends, &[features::FILES_RECEIVE]);
            let link = probe.registry.devices[ID].link.as_ref().expect("a link").id;
            let packet = Packet::new(packet::TYPE_SHARE, serde_json::Map::new());
            probe.registry.handle_packet(ID, link, packet, None);
            probe.registry.remove_link(ID, link);
            let says = std::iter::from_fn(|| probe.files.try_recv().ok()).find_map(|e| match e {
                FilesEvent::Packet {
                    is_awaited,
                    has_job,
                    ..
                } => Some((is_awaited, has_job)),
                _ => None,
            });
            let can = (lists.contains(&saved), lists.contains(&rest));
            assert_eq!(says, Some(can), "{lists:?}");
        }
    }

    /// Its packets may wait in the queue of the module, so that must know it at once.
    #[cfg(feature = "kvm")]
    #[test]
    fn a_device_may_not_drive_from_the_moment_that_it_is_said() {
        for unpaired in [false, true] {
            let mut probe = Probe::new(&["kvm-receive"]);
            let Ok(KvmEvent::PeerReady { may, tx, .. }) = probe.kvm.try_recv() else {
                panic!("not ready")
            };
            // As a transfer of files does.
            let _held = tx.upgrade().expect("the link is there");
            assert_eq!(may.strong_count(), 1);
            if unpaired {
                let effects = vec![PairEffect::RemoveTrust];
                let removed = probe.registry.apply_effects(ID, effects);
                removed.expect("it was paired").wait().expect("removed");
            } else {
                probe
                    .registry
                    .trust
                    .keep(device(ID, &[]))
                    .wait()
                    .expect("save");
                probe.registry.close_outdated_link(ID);
            }
            assert_eq!(may.strong_count(), 0, "unpaired: {unpaired}");
            assert!(matches!(
                probe.kvm.try_recv(),
                Ok(KvmEvent::LinkLost { .. })
            ));
        }
    }

    /// The type passes the gate with `files`, and another device may have the clipboard on.
    #[test]
    fn a_shared_text_needs_the_right_to_the_clipboard() {
        for (allow, passes) in [
            (&["files-receive"][..], false),
            (&["files-receive", "clipboard"], cfg!(feature = "clipboard")),
        ] {
            let mut probe = Probe::new(allow);
            let other = device(&"f".repeat(32), &["clipboard"]);
            probe.registry.trust.keep(other).wait().expect("save");
            probe.heard();
            probe.registry.put_on_clipboard(ID, "text");
            assert_eq!(probe.heard() > 0, passes, "{allow:?}");
        }
    }

    /// Its choice is for one certificate. Another one with the same ID learns nothing of it.
    #[test]
    fn the_lists_are_for_one_certificate() {
        let probe = Probe::new(&["clipboard", "files-receive"]);
        let stranger = probe.registry.features.capabilities(None);
        let always = [packet::TYPE_PING, packet::TYPE_COLOUR, number::CAPABILITY];
        assert_eq!(stranger.incoming, always);
        assert_eq!(stranger.outgoing, always);
        let mut trust = TrustStore::load(probe.tmp.path()).expect("load");
        let [ours, forged] = [(); 2].map(|()| {
            let (id, _, cert_pem, _) = identity::generate_self_signed().expect("certificate");
            let cert = identity::parse_cert_pem(&cert_pem).expect("parse").to_vec();
            (id, cert)
        });
        let mut known = device(&ours.0, &["clipboard", "files-receive"]);
        known.cert_der = ours.1.clone();
        trust.keep(known).wait().expect("save");
        // As if the ID in the forged one were the same.
        let mut wrong = device(&forged.0, &["clipboard", "files-receive"]);
        wrong.cert_der = ours.1.clone();
        trust.keep(wrong).wait().expect("save");
        let mut registry = probe.registry;
        registry.trust = trust;
        let lists = registry.capabilities_for(&ours.1);
        assert_eq!(
            lists != stranger,
            cfg!(any(feature = "clipboard", feature = "files"))
        );
        assert!(registry.capabilities_for(&forged.1) == stranger);
        assert!(registry.capabilities_for(b"no certificate") == stranger);
    }

    #[test]
    fn a_stranger_with_the_same_id_leaves_no_port_behind() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ours = identity::load_or_create(&tmp.path().join("a"), &tmp.path().join("b"));
        let trust = TrustStore::load(tmp.path()).expect("load");
        let mut registry = Registry::new(trust, &ours.expect("identity"), Rc::default());
        for (cert, port) in [(1, None), (1, Some(1750)), (2, None)] {
            let meta = LinkMeta {
                cert_der: vec![cert],
                ..LinkMeta::example(ID, Features::default().capabilities(None))
            };
            registry.add_link(meta, unbounded_channel().0);
            let device = registry.devices.get_mut(ID).expect("listed");
            assert_eq!(device.port, port, "{cert}");
            device.port = Some(1750);
            device.link = None;
        }
    }

    #[test]
    fn a_connection_saves_the_address_only_if_it_has_changed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ours = identity::load_or_create(&tmp.path().join("a"), &tmp.path().join("b"));
        let (id, _, cert_pem, _) = identity::generate_self_signed().expect("certificate");
        let cert_der = identity::parse_cert_pem(&cert_pem).expect("parse").to_vec();
        let mut trust = TrustStore::load(tmp.path()).expect("load");
        // Named as in the example: a new name is saved, too, and the address with it.
        let device = TrustedDevice {
            device_id: id.clone(),
            device_name: "Laptop".to_owned(),
            device_type: "laptop".to_owned(),
            protocol_version: 8,
            cert_der: cert_der.clone(),
            cert_pem,
            paired_at: 0,
            last_address: None,
            allow: None,
            label: None,
            colour: None,
            own_colour: None,
            is_mac: None,
            own_keys: true,
            last_seen: None,
            follows: false,
            always_sees: None,
            last_look: None,
            #[cfg(feature = "screen")]
            last_look_for: None,
            #[cfg(feature = "screen")]
            last_look_name: None,
        };
        trust.keep(device).wait().expect("save");
        let mut registry = Registry::new(trust, &ours.expect("identity"), Rc::default());
        let mut connect = |address: &str| {
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            let meta = LinkMeta {
                cert_der: cert_der.clone(),
                addr: format!("{address}:1716").parse().expect("address"),
                ..LinkMeta::example(&id, Features::default().capabilities(None))
            };
            registry.add_link(meta, tx).expect("accepted");
            saving::all_until(saving::Turn::Later).wait().expect("all");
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

    #[test]
    fn a_known_address_may_call_when_the_list_of_the_others_is_full() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ours = identity::load_or_create(&tmp.path().join("a"), &tmp.path().join("b"));
        let mut trust = TrustStore::load(tmp.path()).expect("load");
        let known = Ipv4Addr::new(10, 0, 0, 7);
        let mut phone = crate::trust::tests::device(ID, &[]);
        phone.last_address = Some(known);
        trust.keep(phone).wait().expect("save");
        let mut registry = Registry::new(trust, &ours.expect("identity"), Rc::default());
        let now = Instant::now();
        let mut is_limited = |ip: Ipv4Addr| registry.is_call_limited(ip.into(), now);
        for n in 0..crate::limits::MAX_TRACKED_KEYS {
            let [.., high, low] = n.to_be_bytes();
            assert!(!is_limited(Ipv4Addr::new(10, 1, high, low)));
        }
        assert!(is_limited(Ipv4Addr::new(10, 2, 0, 1)), "the list is full");
        assert!(!is_limited(known));
        assert!(is_limited(known), "once in a moment");
    }

    #[test]
    fn after_sleep_each_link_is_made_anew() {
        let mut probe = Probe::new(&[]);
        let (ended_tx, mut ended) = unbounded_channel();
        probe.registry.set_ended_tx(ended_tx);
        probe.registry.end_links(|_| false);
        assert!(probe.registry.has_link(ID));
        for _ in 0..2 {
            probe.registry.end_links(|_| true);
            assert!(!probe.registry.has_link(ID));
        }
        let mut messages = std::iter::from_fn(|| probe.link.try_recv().ok());
        assert!(messages.any(|message| matches!(message, LinkMsg::Close)));
        assert!(probe.registry.trust.get(ID).is_some(), "still paired");
        assert_eq!(ended.try_recv().map(|(id, ..)| id), Ok(ID.to_owned()));
        assert_eq!(ended.try_recv(), Err(TryRecvError::Empty), "called once");
    }

    #[test]
    fn without_our_address_a_link_is_cut() {
        let mut probe = Probe::new(&[]);
        let is_connected =
            |registry: &Registry| registry.list_devices_json()[0]["connected"].clone();
        assert_eq!(probe.registry.cut_links(), [0; 0]);
        assert_eq!(is_connected(&probe.registry), true);
        let entry = probe.registry.devices.get_mut(ID).expect("the device");
        let link = entry.link.as_mut().expect("its link");
        link.ours = NOWHERE;
        let id = link.id;
        assert_eq!(probe.registry.cut_links(), [id]);
        assert_eq!(is_connected(&probe.registry), false);
        assert!(probe.registry.has_link(ID), "it may be back in a moment");
    }

    /// `deny <device> clipboard` while the pointer is there: nobody lost anything.
    #[cfg(all(feature = "kvm", feature = "clipboard", target_os = "linux"))]
    #[test]
    fn a_link_that_ends_for_a_choice_is_not_lost() {
        let mut probe = Probe::new(&[features::KVM_SEND, features::CLIPBOARD_SEND]);
        let trust = &mut probe.registry.trust;
        let denied = trust.set_allowed(ID, &[features::CLIPBOARD_SEND], false);
        denied.expect("saved");
        assert!(probe.registry.close_outdated_link(ID).is_some());
        assert_eq!(probe.lost(), Some(false));

        let mut probe = Probe::new(&[features::KVM_SEND]);
        let link = probe.registry.devices[ID].link.as_ref().expect("a link").id;
        probe.registry.remove_link(ID, link);
        assert_eq!(probe.lost(), Some(true));
    }
}
