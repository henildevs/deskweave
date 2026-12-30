// SPDX-License-Identifier: GPL-3.0-only

//! The keys for one session. Each side makes its own, tells the public half over the paired link, and lets in nobody but
//! the one key that it heard there (RFC 7250: a public key without a certificate).

use std::sync::Arc;

use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use ring::rand::SystemRandom;
use ring::signature::Ed25519KeyPair;
use rustls::client::AlwaysResolvesClientRawPublicKeys;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::ring::{cipher_suite, kx_group, sign};
use rustls::crypto::{
    CryptoProvider, GetRandomFailed, KeyProvider, SecureRandom, WebPkiSupportedAlgorithms,
    verify_tls13_signature_with_raw_key,
};
use rustls::pki_types::{
    CertificateDer, PrivateKeyDer, ServerName, SubjectPublicKeyInfoDer, UnixTime,
};
use rustls::server::AlwaysResolvesServerRawPublicKeys;
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::sign::CertifiedKey;
use rustls::version::TLS13;
use rustls::{
    ClientConfig, DigitallySignedStruct, DistinguishedName, Error, ServerConfig, SignatureScheme,
};

/// Our key. The private half never leaves this program.
pub struct Mine(Arc<CertifiedKey>);

impl Mine {
    pub fn new() -> Result<Self, Error> {
        let none = |_| Error::General("no key".to_owned());
        let random = SystemRandom::new();
        let key = Ed25519KeyPair::generate_pkcs8(&random);
        let key = key.map_err(none)?.as_ref().to_vec().into();
        let key = sign::any_eddsa_type(&key)?;
        let public = key
            .public_key()
            .ok_or(Error::General("no public key".to_owned()))?;
        let public = CertificateDer::from(public.as_ref().to_vec());
        Ok(Self(Arc::new(CertifiedKey::new(vec![public], key))))
    }

    pub fn public(&self) -> &[u8] {
        self.0.cert.first().map_or(&[], |key| key.as_ref())
    }

    /// For the side whose screen is seen. It calls, so it knows whom it talks to before anything of the screen leaves.
    pub fn to_call(&self, other: Vec<u8>) -> Result<QuicClientConfig, Error> {
        let only = Only::new(other);
        let mut config = ClientConfig::builder_with_provider(only.crypto.clone())
            .with_protocol_versions(&[&TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(only)
            .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(
                self.0.clone(),
            )));
        config.alpn_protocols = vec![ALPN.to_vec()];
        QuicClientConfig::try_from(config).map_err(|e| Error::General(e.to_string()))
    }

    /// For the side that looks.
    pub fn to_answer(&self, other: Vec<u8>) -> Result<QuicServerConfig, Error> {
        let only = Only::new(other);
        let mut config = ServerConfig::builder_with_provider(only.crypto.clone())
            .with_protocol_versions(&[&TLS13])?
            .with_client_cert_verifier(only)
            .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(
                self.0.clone(),
            )));
        config.alpn_protocols = vec![ALPN.to_vec()];
        // Nobody comes back with an old ticket: a session has one connection.
        config.send_tls13_tickets = 0;
        QuicServerConfig::try_from(config).map_err(|e| Error::General(e.to_string()))
    }
}

/// Both ends are the same program, so one way of each kind is enough. All others together would be 340 KB of it.
fn crypto() -> CryptoProvider {
    CryptoProvider {
        // QUIC needs this one in any case, and nearly every processor has it built in.
        cipher_suites: vec![cipher_suite::TLS13_AES_128_GCM_SHA256],
        kx_groups: vec![kx_group::X25519],
        signature_verification_algorithms: SIGNED,
        secure_random: &Ours,
        key_provider: &Ours,
    }
}

static SIGNED: WebPkiSupportedAlgorithms = WebPkiSupportedAlgorithms {
    all: &[webpki::ring::ED25519],
    mapping: &[(SignatureScheme::ED25519, &[webpki::ring::ED25519])],
};

#[derive(Debug)]
struct Ours;

impl SecureRandom for Ours {
    fn fill(&self, bytes: &mut [u8]) -> Result<(), GetRandomFailed> {
        ring::rand::SecureRandom::fill(&SystemRandom::new(), bytes).map_err(|_| GetRandomFailed)
    }
}

/// Our key is not loaded from anywhere.
impl KeyProvider for Ours {
    fn load_private_key(
        &self,
        _: PrivateKeyDer<'static>,
    ) -> Result<Arc<dyn rustls::sign::SigningKey>, Error> {
        Err(Error::General("no other key".to_owned()))
    }
}

const ALPN: &[u8] = b"weave-screen";

/// The one key that the paired link named. Who shows it also has to prove that they have its private half.
#[derive(Debug)]
struct Only {
    key: Vec<u8>,
    crypto: Arc<CryptoProvider>,
}

impl Only {
    fn new(key: Vec<u8>) -> Arc<Self> {
        let crypto = Arc::new(crypto());
        Arc::new(Self { key, crypto })
    }

    fn is(&self, shown: &CertificateDer<'_>, more: &[CertificateDer<'_>]) -> Result<(), Error> {
        if more.is_empty() && shown.as_ref() == self.key {
            Ok(())
        } else {
            Err(Error::General("another key".to_owned()))
        }
    }

    fn has_signed(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        let key = SubjectPublicKeyInfoDer::from(key.as_ref());
        let known = &self.crypto.signature_verification_algorithms;
        verify_tls13_signature_with_raw_key(message, &key, signed, known)
    }
}

/// QUIC has no older TLS, so nobody ever asks this.
fn no_old_tls() -> Result<HandshakeSignatureValid, Error> {
    Err(Error::General("only TLS 1.3".to_owned()))
}

impl ServerCertVerifier for Only {
    fn verify_server_cert(
        &self,
        shown: &CertificateDer<'_>,
        more: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.is(shown, more)
            .map(|()| ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        no_old_tls()
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.has_signed(message, key, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

impl ClientCertVerifier for Only {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        shown: &CertificateDer<'_>,
        more: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        self.is(shown, more)
            .map(|()| ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        no_old_tls()
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.has_signed(message, key, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use std::future::pending;
    use std::net::UdpSocket;

    use super::*;
    use crate::end::End;
    use crate::line::Peer;
    use crate::way::{answer, call};

    /// Who is seen calls who looks. For each: the key that the other one expects, and the one that it really has.
    async fn meet(seen: [&Mine; 2], looks: [&Mine; 2]) -> [Option<End>; 2] {
        let sockets = [(); 2].map(|()| UdpSocket::bind("127.0.0.1:0").expect("a socket"));
        let peer = |socket: &UdpSocket, key: &Mine| Peer {
            address: socket.local_addr().expect("an address"),
            key: key.public().to_vec(),
        };
        let to_looks = peer(&sockets[1], looks[0]);
        let to_seen = peer(&sockets[0], seen[0]);
        let [one, other] = sockets;
        let (called, answered) = tokio::join!(
            call(one, seen[1], to_looks, pending()),
            answer(other, looks[1], to_seen, true)
        );
        [called.err(), answered.err()]
    }

    #[tokio::test]
    async fn the_public_half_alone_opens_nothing() {
        let new = || Mine::new().expect("a key");
        let (seen, looks) = (new(), new());
        assert_eq!(meet([&seen; 2], [&looks; 2]).await, [None, None]);
        // Somebody read the packets of the link, so they know the public halves, and sign with a key of their own.
        let thief = |of: &Mine| {
            let cert = of.0.cert.clone();
            Mine(Arc::new(CertifiedKey::new(cert, new().0.key.clone())))
        };
        let refused = [Some(End::Refused), Some(End::Silent)];
        let (as_seen, as_looks) = (thief(&seen), thief(&looks));
        let (one, other) = tokio::join!(
            meet([&seen, &as_seen], [&looks; 2]),
            meet([&seen; 2], [&looks, &as_looks])
        );
        assert_eq!((one, other), (refused, refused));
    }
}
