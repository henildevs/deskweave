// SPDX-License-Identifier: GPL-3.0-only

use ring::digest::{Context, SHA256};

use crate::packet::Packet;

pub const MAX_CLOCK_SKEW_SECS: i64 = 1800;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairState {
    NotPaired,
    Requested,
    RequestedByPeer,
    /// We asked and the other side has said yes, but our user has not compared the code yet.
    AcceptedByPeer,
    Paired,
}

impl PairState {
    pub fn as_str(self) -> &'static str {
        match self {
            PairState::NotPaired => "not_paired",
            PairState::Requested => "requested",
            PairState::RequestedByPeer => "requested_by_peer",
            PairState::AcceptedByPeer => "accepted_by_peer",
            PairState::Paired => "paired",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairEffect {
    Send(Packet),
    StartTimer,
    SaveTrust,
    RemoveTrust,
    /// We end it, but the other side may have said yes, or may not hear our no: a link can be dead
    /// for a minute before anybody knows.
    MayBelieve,
    RecordFailure,
    ClearFailures,
    /// A request was refused because the clocks differ too much.
    ClocksDiffer,
    LogInfo(String),
    LogDebug(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadStateError(pub &'static str);

/// Computes KDE Connect protocol v8's 8-character uppercase hex verification key.
pub fn verification_code(our_spki: &[u8], peer_spki: &[u8], timestamp_secs: i64) -> String {
    let (greater, lesser) = if our_spki >= peer_spki {
        (our_spki, peer_spki)
    } else {
        (peer_spki, our_spki)
    };

    let mut ctx = Context::new(&SHA256);
    ctx.update(greater);
    ctx.update(lesser);
    let ts_str = timestamp_secs.to_string();
    ctx.update(ts_str.as_bytes());
    let digest = ctx.finish();

    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(8);
    for &b in &digest.as_ref()[..4] {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Pure pairing state machine for a single device.
#[derive(Debug, Clone)]
pub struct PairingMachine {
    state: PairState,
    verification: Option<String>,
    /// Our request needs our yes too.
    confirm: bool,
    /// When we asked.
    asked: i64,
}

impl PairingMachine {
    pub fn new(paired: bool) -> Self {
        Self {
            state: if paired {
                PairState::Paired
            } else {
                PairState::NotPaired
            },
            verification: None,
            confirm: false,
            asked: 0,
        }
    }

    pub fn state(&self) -> PairState {
        self.state
    }

    /// The code of the request that waits for an answer.
    pub fn pending_code(&self) -> Option<&str> {
        match self.state {
            PairState::NotPaired | PairState::Paired => None,
            _ => self.verification(),
        }
    }

    pub fn verification(&self) -> Option<&str> {
        self.verification.as_deref()
    }

    // Explicit parameters keep the pairing state machine pure and free of external types.
    #[allow(clippy::too_many_arguments)]
    pub fn on_pair_packet(
        &mut self,
        wants_pair: bool,
        timestamp: Option<i64>,
        now_secs: i64,
        peer_locked: bool,
        our_spki: &[u8],
        peer_spki: &[u8],
        peer_name: &str,
        peer_id: &str,
    ) -> Vec<PairEffect> {
        let mut effects = Vec::new();
        if wants_pair {
            match self.state {
                PairState::Requested if self.confirm => {
                    // Both asked at once: the earlier request gives the code, so both sides show the same.
                    if let Some(ts) = timestamp.filter(|&ts| {
                        ts < self.asked && self.asked.abs_diff(ts) <= MAX_CLOCK_SKEW_SECS as u64
                    }) {
                        self.verification = Some(verification_code(our_spki, peer_spki, ts));
                    }
                    effects.push(PairEffect::StartTimer);
                    self.state = PairState::AcceptedByPeer;
                    effects.push(PairEffect::LogInfo(format!(
                        "\"{peer_name}\" ({peer_id}) said yes to pairing, our yes is missing"
                    )));
                }
                PairState::Requested => {
                    self.state = PairState::Paired;
                    self.verification = None;
                    effects.push(PairEffect::SaveTrust);
                    effects.push(PairEffect::ClearFailures);
                    effects.push(PairEffect::LogInfo(format!(
                        "paired with \"{peer_name}\" ({peer_id})"
                    )));
                }
                PairState::RequestedByPeer | PairState::AcceptedByPeer => {
                    // Ignore second request before the first timed out.
                }
                PairState::Paired => {
                    let Some(ts) = timestamp else {
                        // Ignore accept from a device we already trust.
                        return effects;
                    };
                    self.state = PairState::NotPaired;
                    self.verification = None;
                    effects.push(PairEffect::RemoveTrust);
                    effects.push(PairEffect::LogInfo(format!(
                        "unpaired \"{peer_name}\" ({peer_id})"
                    )));
                    self.handle_pair_request_not_paired(
                        Some(ts),
                        now_secs,
                        peer_locked,
                        our_spki,
                        peer_spki,
                        peer_name,
                        peer_id,
                        &mut effects,
                    );
                }
                PairState::NotPaired => {
                    self.handle_pair_request_not_paired(
                        timestamp,
                        now_secs,
                        peer_locked,
                        our_spki,
                        peer_spki,
                        peer_name,
                        peer_id,
                        &mut effects,
                    );
                }
            }
        } else {
            match self.state {
                PairState::NotPaired => {}
                PairState::Requested | PairState::AcceptedByPeer => {
                    self.state = PairState::NotPaired;
                    self.verification = None;
                    effects.push(PairEffect::LogInfo(format!(
                        "\"{peer_name}\" ({peer_id}) said no to pairing"
                    )));
                }
                PairState::RequestedByPeer => {
                    self.state = PairState::NotPaired;
                    self.verification = None;
                    effects.push(PairEffect::RecordFailure);
                }
                PairState::Paired => {
                    self.state = PairState::NotPaired;
                    self.verification = None;
                    effects.push(PairEffect::RemoveTrust);
                    effects.push(PairEffect::LogInfo(format!(
                        "unpaired \"{peer_name}\" ({peer_id})"
                    )));
                }
            }
        }
        effects
    }

    // Explicit parameters keep the pairing state machine pure and free of external types.
    #[allow(clippy::too_many_arguments)]
    fn handle_pair_request_not_paired(
        &mut self,
        timestamp: Option<i64>,
        now_secs: i64,
        peer_locked: bool,
        our_spki: &[u8],
        peer_spki: &[u8],
        peer_name: &str,
        peer_id: &str,
        effects: &mut Vec<PairEffect>,
    ) {
        let Some(ts) = timestamp else {
            return;
        };
        if ts.abs_diff(now_secs) > MAX_CLOCK_SKEW_SECS as u64 {
            effects.push(PairEffect::ClocksDiffer);
            effects.push(PairEffect::LogInfo(
                "pairing refused: device clocks are out of sync".to_owned(),
            ));
            return;
        }
        if peer_locked {
            effects.push(PairEffect::LogDebug(format!(
                "ignoring pair request from locked out address for {peer_id}"
            )));
            return;
        }
        let code = verification_code(our_spki, peer_spki, ts);
        self.state = PairState::RequestedByPeer;
        self.verification = Some(code.clone());
        effects.push(PairEffect::StartTimer);
        effects.push(PairEffect::LogInfo(format!(
            "pair request from \"{peer_name}\" ({peer_id}) code {code}"
        )));
    }

    pub fn cmd_pair(
        &mut self,
        now_secs: i64,
        our_spki: &[u8],
        peer_spki: &[u8],
        peer_name: &str,
        peer_id: &str,
        confirm: bool,
    ) -> Result<Vec<PairEffect>, BadStateError> {
        match self.state {
            PairState::NotPaired => {
                (self.confirm, self.asked) = (confirm, now_secs);
                let code = verification_code(our_spki, peer_spki, now_secs);
                self.state = PairState::Requested;
                self.verification = Some(code);
                Ok(vec![
                    PairEffect::Send(Packet::pair_request(now_secs)),
                    PairEffect::StartTimer,
                ])
            }
            // The user has not seen the code of this request.
            PairState::RequestedByPeer if confirm => Ok(Vec::new()),
            PairState::RequestedByPeer => self.cmd_accept(peer_name, peer_id),
            PairState::Requested | PairState::AcceptedByPeer => {
                Err(BadStateError("pairing already requested"))
            }
            PairState::Paired => Err(BadStateError("already paired")),
        }
    }

    pub fn cmd_accept(
        &mut self,
        peer_name: &str,
        peer_id: &str,
    ) -> Result<Vec<PairEffect>, BadStateError> {
        let mut effects = Vec::new();
        match self.state {
            PairState::RequestedByPeer => effects.push(PairEffect::Send(Packet::pair_accept())),
            // It is paired there already.
            PairState::AcceptedByPeer => {}
            _ => return Err(BadStateError("no pairing request from this device")),
        }
        self.state = PairState::Paired;
        self.verification = None;
        effects.extend([
            PairEffect::SaveTrust,
            PairEffect::ClearFailures,
            PairEffect::LogInfo(format!("paired with \"{peer_name}\" ({peer_id})")),
        ]);
        Ok(effects)
    }

    pub fn cmd_reject(&mut self) -> Result<Vec<PairEffect>, BadStateError> {
        match self.state {
            PairState::RequestedByPeer => {
                self.state = PairState::NotPaired;
                self.verification = None;
                Ok(vec![
                    PairEffect::Send(Packet::pair_reject()),
                    PairEffect::RecordFailure,
                ])
            }
            PairState::Requested | PairState::AcceptedByPeer => {
                self.state = PairState::NotPaired;
                self.verification = None;
                Ok(vec![
                    PairEffect::MayBelieve,
                    PairEffect::Send(Packet::pair_reject()),
                ])
            }
            PairState::NotPaired | PairState::Paired => {
                Err(BadStateError("no pairing in progress"))
            }
        }
    }

    pub fn cmd_unpair(
        &mut self,
        peer_name: &str,
        peer_id: &str,
    ) -> Result<Vec<PairEffect>, BadStateError> {
        // Takes back our own request: the other device could still say yes.
        if matches!(self.state, PairState::Requested | PairState::AcceptedByPeer) {
            return self.cmd_reject();
        }
        if self.state != PairState::Paired {
            return Err(BadStateError("not paired"));
        }
        self.state = PairState::NotPaired;
        self.verification = None;
        Ok(vec![
            PairEffect::MayBelieve,
            PairEffect::Send(Packet::pair_reject()),
            PairEffect::RemoveTrust,
            PairEffect::LogInfo(format!("unpaired \"{peer_name}\" ({peer_id})")),
        ])
    }

    pub fn on_timeout(&mut self) -> Vec<PairEffect> {
        match self.state {
            PairState::Requested | PairState::AcceptedByPeer => {
                self.state = PairState::NotPaired;
                self.verification = None;
                vec![
                    PairEffect::MayBelieve,
                    PairEffect::Send(Packet::pair_reject()),
                ]
            }
            PairState::RequestedByPeer => {
                self.state = PairState::NotPaired;
                self.verification = None;
                vec![
                    PairEffect::Send(Packet::pair_reject()),
                    PairEffect::RecordFailure,
                ]
            }
            PairState::NotPaired | PairState::Paired => Vec::new(),
        }
    }

    /// A yes from the other side outlives the link: a device links anew when a switch is turned
    /// there, and our user may still be on the way from there to here.
    pub fn on_disconnect(&mut self) {
        if matches!(
            self.state,
            PairState::Requested | PairState::RequestedByPeer
        ) {
            self.state = PairState::NotPaired;
            self.verification = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::SubjectPublicKeyInfoDer;
    use rustls::pki_types::pem::PemObject;

    const SPKI_A_PEM: &str = include_str!("../tests/fixtures/spki_a.pem");
    const SPKI_B_PEM: &str = include_str!("../tests/fixtures/spki_b.pem");
    const NOW: i64 = 1_797_865_371;
    const NAME: &str = "Peer";
    const ID: &str = "0123456789abcdef0123456789abcdef";

    fn fixture_keys() -> (Vec<u8>, Vec<u8>) {
        let a = SubjectPublicKeyInfoDer::from_pem_slice(SPKI_A_PEM.as_bytes())
            .expect("parse spki_a")
            .as_ref()
            .to_vec();
        let b = SubjectPublicKeyInfoDer::from_pem_slice(SPKI_B_PEM.as_bytes())
            .expect("parse spki_b")
            .as_ref()
            .to_vec();
        (a, b)
    }

    #[test]
    fn verification_code_vectors_and_order_independence() {
        let (a, b) = fixture_keys();
        assert_eq!(verification_code(&a, &b, NOW), "2824D91B");
        assert_eq!(verification_code(&b, &a, NOW), "2824D91B");
        assert_ne!(verification_code(&a, &b, NOW), "ED3DFAC3");
    }

    // --- Received pair: true ---

    #[test]
    fn rx_pair_true_when_requested_becomes_paired() {
        let (a, b) = fixture_keys();
        let mut m = PairingMachine::new(false);
        let _ = m.cmd_pair(NOW, &a, &b, NAME, ID, false).expect("request");
        assert_eq!(m.state(), PairState::Requested);

        let fx = m.on_pair_packet(true, None, NOW, false, &a, &b, NAME, ID);
        assert_eq!(m.state(), PairState::Paired);
        assert!(m.verification().is_none());
        assert!(fx.contains(&PairEffect::SaveTrust));
        assert!(fx.contains(&PairEffect::ClearFailures));
        assert!(
            fx.iter()
                .any(|e| matches!(e, PairEffect::LogInfo(s) if s.contains("paired with")))
        );
    }

    /// Somebody presses "Connect" on both computers before either has heard the other.
    #[test]
    fn who_asks_at_the_same_moment_sees_the_same_code() {
        let (a, b) = fixture_keys();
        let skew = MAX_CLOCK_SKEW_SECS;
        for (later, is_same) in [(0, true), (1, true), (skew, true), (skew + 1, false)] {
            let (mut first, mut second) = (PairingMachine::new(false), PairingMachine::new(false));
            let then = NOW + later;
            first.cmd_pair(NOW, &a, &b, NAME, ID, true).expect("asked");
            second
                .cmd_pair(then, &b, &a, NAME, ID, true)
                .expect("asked");
            first.on_pair_packet(true, Some(then), then, false, &a, &b, NAME, ID);
            second.on_pair_packet(true, Some(NOW), then, false, &b, &a, NAME, ID);
            for side in [&first, &second] {
                assert_eq!(side.state(), PairState::AcceptedByPeer);
            }
            // A time from long ago would give a stranger many codes to choose from.
            let codes = (first.pending_code(), second.pending_code());
            assert_eq!(codes.0, Some("2824D91B"));
            assert_eq!(codes.0 == codes.1, is_same, "{later} s later");
        }
    }

    #[test]
    fn rx_pair_true_when_requested_by_peer_is_ignored() {
        let (a, b) = fixture_keys();
        let mut m = PairingMachine::new(false);
        let _ = m.on_pair_packet(true, Some(NOW), NOW, false, &a, &b, NAME, ID);
        let code = m.verification().expect("code").to_owned();

        let fx = m.on_pair_packet(true, Some(NOW + 1), NOW + 1, false, &a, &b, NAME, ID);
        assert!(fx.is_empty());
        assert_eq!(m.state(), PairState::RequestedByPeer);
        assert_eq!(m.verification(), Some(code.as_str()));
    }

    #[test]
    fn rx_pair_true_without_timestamp_when_paired_is_ignored() {
        let (a, b) = fixture_keys();
        let mut m = PairingMachine::new(true);
        let fx = m.on_pair_packet(true, None, NOW, false, &a, &b, NAME, ID);
        assert!(fx.is_empty());
        assert_eq!(m.state(), PairState::Paired);
    }

    #[test]
    fn rx_pair_true_with_timestamp_when_paired_unpairs_and_requests() {
        let (a, b) = fixture_keys();
        let mut m = PairingMachine::new(true);
        let fx = m.on_pair_packet(true, Some(NOW), NOW, false, &a, &b, NAME, ID);
        assert_eq!(m.state(), PairState::RequestedByPeer);
        assert_eq!(m.verification(), Some("2824D91B"));
        assert!(fx.contains(&PairEffect::RemoveTrust));
        assert!(fx.contains(&PairEffect::StartTimer));
        assert!(
            fx.iter()
                .any(|e| matches!(e, PairEffect::LogInfo(s) if s.contains("unpaired")))
        );
        assert!(
            fx.iter()
                .any(|e| matches!(e, PairEffect::LogInfo(s) if s.contains("pair request from")))
        );
    }

    #[test]
    fn rx_pair_true_when_not_paired_without_timestamp_ignored() {
        let (a, b) = fixture_keys();
        let mut m = PairingMachine::new(false);
        let fx = m.on_pair_packet(true, None, NOW, false, &a, &b, NAME, ID);
        assert!(fx.is_empty());
        assert_eq!(m.state(), PairState::NotPaired);
    }

    #[test]
    fn rx_pair_true_clock_skew_boundaries() {
        let (a, b) = fixture_keys();

        for delta in [MAX_CLOCK_SKEW_SECS, -MAX_CLOCK_SKEW_SECS] {
            let mut m = PairingMachine::new(false);
            let fx = m.on_pair_packet(true, Some(NOW + delta), NOW, false, &a, &b, NAME, ID);
            assert_eq!(m.state(), PairState::RequestedByPeer, "delta={delta}");
            assert!(fx.contains(&PairEffect::StartTimer));
        }

        for delta in [MAX_CLOCK_SKEW_SECS + 1, -(MAX_CLOCK_SKEW_SECS + 1)] {
            let mut m = PairingMachine::new(false);
            let fx = m.on_pair_packet(true, Some(NOW + delta), NOW, false, &a, &b, NAME, ID);
            assert_eq!(m.state(), PairState::NotPaired, "delta={delta}");
            assert!(fx.contains(&PairEffect::LogInfo(
                "pairing refused: device clocks are out of sync".to_owned()
            )));
        }
    }

    #[test]
    fn rx_pair_true_when_locked_out_is_ignored() {
        let (a, b) = fixture_keys();
        let mut m = PairingMachine::new(false);
        let fx = m.on_pair_packet(true, Some(NOW), NOW, true, &a, &b, NAME, ID);
        assert_eq!(m.state(), PairState::NotPaired);
        assert!(fx.iter().any(|e| matches!(e, PairEffect::LogDebug(_))));
    }

    // --- Received pair: false ---

    #[test]
    fn rx_pair_false_when_not_paired_ignored() {
        let (a, b) = fixture_keys();
        let mut m = PairingMachine::new(false);
        assert!(
            m.on_pair_packet(false, None, NOW, false, &a, &b, NAME, ID)
                .is_empty()
        );
        assert_eq!(m.state(), PairState::NotPaired);
    }

    #[test]
    fn rx_pair_false_when_requested_stops_timer_no_failure() {
        let (a, b) = fixture_keys();
        let mut m = PairingMachine::new(false);
        let _ = m.cmd_pair(NOW, &a, &b, NAME, ID, false).expect("pair");
        let fx = m.on_pair_packet(false, None, NOW, false, &a, &b, NAME, ID);
        assert_eq!(m.state(), PairState::NotPaired);
        assert!(m.verification().is_none());
        assert!(!fx.contains(&PairEffect::RecordFailure));
    }

    #[test]
    fn rx_pair_false_when_requested_by_peer_records_failure() {
        let (a, b) = fixture_keys();
        let mut m = PairingMachine::new(false);
        let _ = m.on_pair_packet(true, Some(NOW), NOW, false, &a, &b, NAME, ID);
        let fx = m.on_pair_packet(false, None, NOW, false, &a, &b, NAME, ID);
        assert_eq!(m.state(), PairState::NotPaired);
        assert!(m.verification().is_none());
        assert!(fx.contains(&PairEffect::RecordFailure));
    }

    #[test]
    fn rx_pair_false_when_paired_removes_trust() {
        let (a, b) = fixture_keys();
        let mut m = PairingMachine::new(true);
        let fx = m.on_pair_packet(false, None, NOW, false, &a, &b, NAME, ID);
        assert_eq!(m.state(), PairState::NotPaired);
        assert!(fx.contains(&PairEffect::RemoveTrust));
        assert!(
            fx.iter()
                .any(|e| matches!(e, PairEffect::LogInfo(s) if s.contains("unpaired")))
        );
    }

    // --- Commands ---

    #[test]
    fn cmd_pair_all_states() {
        let (a, b) = fixture_keys();

        // NotPaired -> Requested
        let mut m = PairingMachine::new(false);
        let fx = m.cmd_pair(NOW, &a, &b, NAME, ID, false).expect("pair");
        assert_eq!(m.state(), PairState::Requested);
        assert_eq!(m.verification(), Some("2824D91B"));
        assert!(fx.contains(&PairEffect::StartTimer));
        assert!(fx.iter().any(|e| matches!(
            e,
            PairEffect::Send(p) if p.body_bool("pair") == Some(true) && p.body_i64("timestamp") == Some(NOW)
        )));

        // Requested -> error
        assert_eq!(
            m.cmd_pair(NOW, &a, &b, NAME, ID, false),
            Err(BadStateError("pairing already requested"))
        );

        // RequestedByPeer -> acts as accept
        let mut m = PairingMachine::new(false);
        let _ = m.on_pair_packet(true, Some(NOW), NOW, false, &a, &b, NAME, ID);
        let fx = m
            .cmd_pair(NOW, &a, &b, NAME, ID, false)
            .expect("accept via pair");
        assert_eq!(m.state(), PairState::Paired);
        assert!(fx.contains(&PairEffect::SaveTrust));
        assert!(fx.iter().any(|e| matches!(
            e,
            PairEffect::Send(p) if p.body_bool("pair") == Some(true) && !p.body.contains_key("timestamp")
        )));

        // Paired -> error
        assert_eq!(
            m.cmd_pair(NOW, &a, &b, NAME, ID, false),
            Err(BadStateError("already paired"))
        );
    }

    #[test]
    fn cmd_accept_all_states() {
        let (a, b) = fixture_keys();
        let mut m = PairingMachine::new(false);
        assert_eq!(
            m.cmd_accept(NAME, ID),
            Err(BadStateError("no pairing request from this device"))
        );

        let _ = m.cmd_pair(NOW, &a, &b, NAME, ID, false).expect("pair");
        assert_eq!(
            m.cmd_accept(NAME, ID),
            Err(BadStateError("no pairing request from this device"))
        );

        let mut m = PairingMachine::new(true);
        assert_eq!(
            m.cmd_accept(NAME, ID),
            Err(BadStateError("no pairing request from this device"))
        );

        let mut m = PairingMachine::new(false);
        let _ = m.on_pair_packet(true, Some(NOW), NOW, false, &a, &b, NAME, ID);
        let fx = m.cmd_accept(NAME, ID).expect("accept");
        assert_eq!(m.state(), PairState::Paired);
        assert!(m.verification().is_none());
        assert!(fx.contains(&PairEffect::SaveTrust));
    }

    #[test]
    fn cmd_reject_all_states() {
        let (a, b) = fixture_keys();
        let mut m = PairingMachine::new(false);
        assert_eq!(m.cmd_reject(), Err(BadStateError("no pairing in progress")));

        let mut m = PairingMachine::new(true);
        assert_eq!(m.cmd_reject(), Err(BadStateError("no pairing in progress")));

        // RequestedByPeer -> counts failure
        let mut m = PairingMachine::new(false);
        let _ = m.on_pair_packet(true, Some(NOW), NOW, false, &a, &b, NAME, ID);
        let fx = m.cmd_reject().expect("reject");
        assert_eq!(m.state(), PairState::NotPaired);
        assert!(fx.contains(&PairEffect::RecordFailure));
        assert!(fx.iter().any(|e| matches!(
            e,
            PairEffect::Send(p) if p.body_bool("pair") == Some(false)
        )));

        // Requested -> does not count failure
        let mut m = PairingMachine::new(false);
        let _ = m.cmd_pair(NOW, &a, &b, NAME, ID, false).expect("pair");
        let fx = m.cmd_reject().expect("cancel");
        assert_eq!(m.state(), PairState::NotPaired);
        assert!(!fx.contains(&PairEffect::RecordFailure));
    }

    #[test]
    fn cmd_unpair_all_states() {
        let (a, b) = fixture_keys();
        let mut m = PairingMachine::new(false);
        assert_eq!(m.cmd_unpair(NAME, ID), Err(BadStateError("not paired")));

        // Our own request is taken back: a late yes does nothing, and a new request is a question.
        let _ = m.cmd_pair(NOW, &a, &b, NAME, ID, false).expect("pair");
        let fx = m.cmd_unpair(NAME, ID).expect("take back");
        assert!(fx.iter().any(|e| matches!(e, PairEffect::Send(_))));
        let _ = m.on_pair_packet(true, None, NOW, false, &a, &b, NAME, ID);
        assert_eq!(m.state(), PairState::NotPaired);
        let _ = m.on_pair_packet(true, Some(NOW), NOW, false, &a, &b, NAME, ID);
        assert_eq!(m.state(), PairState::RequestedByPeer);

        let mut m = PairingMachine::new(false);
        let _ = m.on_pair_packet(true, Some(NOW), NOW, false, &a, &b, NAME, ID);
        assert_eq!(m.cmd_unpair(NAME, ID), Err(BadStateError("not paired")));

        // Connected unpair sends pair: false and removes trust.
        let mut m = PairingMachine::new(true);
        let fx = m.cmd_unpair(NAME, ID).expect("unpair connected");
        assert_eq!(m.state(), PairState::NotPaired);
        assert!(fx.contains(&PairEffect::RemoveTrust));
        assert!(fx.iter().any(|e| matches!(
            e,
            PairEffect::Send(p) if p.body_bool("pair") == Some(false)
        )));
    }

    #[test]
    fn timeout_behaviour() {
        let (a, b) = fixture_keys();

        let mut m = PairingMachine::new(false);
        let _ = m.cmd_pair(NOW, &a, &b, NAME, ID, false).expect("pair");
        let fx = m.on_timeout();
        assert_eq!(m.state(), PairState::NotPaired);
        assert!(m.verification().is_none());
        assert!(fx.iter().any(|e| matches!(
            e,
            PairEffect::Send(p) if p.body_bool("pair") == Some(false)
        )));
        assert!(!fx.contains(&PairEffect::RecordFailure));

        let mut m = PairingMachine::new(false);
        let _ = m.on_pair_packet(true, Some(NOW), NOW, false, &a, &b, NAME, ID);
        let fx = m.on_timeout();
        assert_eq!(m.state(), PairState::NotPaired);
        assert!(m.verification().is_none());
        assert!(fx.contains(&PairEffect::RecordFailure));
        assert!(fx.iter().any(|e| matches!(
            e,
            PairEffect::Send(p) if p.body_bool("pair") == Some(false)
        )));

        let mut m = PairingMachine::new(true);
        assert!(m.on_timeout().is_empty());
        assert_eq!(m.state(), PairState::Paired);
    }

    #[test]
    fn disconnect_resets_in_progress_pairing_without_sending() {
        let (a, b) = fixture_keys();
        let mut m = PairingMachine::new(false);
        let _ = m.cmd_pair(NOW, &a, &b, NAME, ID, false).expect("pair");
        m.on_disconnect();
        assert_eq!(m.state(), PairState::NotPaired);
        assert!(m.verification().is_none());

        let _ = m.on_pair_packet(true, Some(NOW), NOW, false, &a, &b, NAME, ID);
        m.on_disconnect();
        assert_eq!(m.state(), PairState::NotPaired);
        assert!(m.verification().is_none());

        let mut m = PairingMachine::new(true);
        m.on_disconnect();
        assert_eq!(m.state(), PairState::Paired);
    }
}
