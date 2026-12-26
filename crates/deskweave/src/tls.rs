// SPDX-License-Identifier: GPL-3.0-only

use std::net::IpAddr;
use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, KeyProvider};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::ParsedCertificate;
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::sign::SigningKey;
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, Error as TlsError,
    ServerConfig, SignatureScheme,
};
use x509_cert::der::{Decode, asn1::AnyRef};
use x509_cert::name::Name;

use crate::packet;

/// Extracts the subject Common Name (CN) from a DER-encoded X.509 certificate.
pub fn cert_device_id(der: &[u8]) -> Option<String> {
    // What rustls checks the signature with, too: whatever it refuses has no name here. It does not give the name itself.
    ParsedCertificate::try_from(&CertificateDer::from(der)).ok()?;
    let cert = AnyRef::from_der(der).ok()?;
    let mut rest = AnyRef::from_der_partial(cert.value()).ok()?.0.value();
    // Before the subject: version, serial number, algorithm, issuer, dates.
    for _ in 0..5 {
        rest = AnyRef::from_der_partial(rest).ok()?.1;
    }
    let cn = Name::from_der_partial(rest).ok()?.0.common_name().ok()??;
    Some(cn.value().into_owned())
}

/// Extracts the DER-encoded `SubjectPublicKeyInfo` from a DER-encoded X.509 certificate.
pub fn cert_spki_der(der: &[u8]) -> Vec<u8> {
    ParsedCertificate::try_from(&CertificateDer::from(der))
        .map(|cert| cert.subject_public_key_info().to_vec())
        .unwrap_or_default()
}

/// Custom certificate verifier for KDE Connect's self-signed certificates.
///
/// Checks only that the peer certificate parses as X.509 and carries a valid
/// KDE Connect device ID as its subject CN. Handshake signatures are ALWAYS
/// verified with the real `ring` crypto provider algorithms. Pinning and CN
/// equality with the identity packet happen immediately after the handshake.
#[derive(Debug)]
struct PeerCertVerifier {
    provider: Arc<CryptoProvider>,
}

impl PeerCertVerifier {
    fn check_cert_shape(&self, end_entity: &CertificateDer<'_>) -> Result<(), TlsError> {
        let Some(cn) = cert_device_id(end_entity.as_ref()) else {
            return Err(TlsError::InvalidCertificate(CertificateError::BadEncoding));
        };
        if !packet::is_valid_device_id(&cn) {
            return Err(TlsError::InvalidCertificate(
                CertificateError::NotValidForName,
            ));
        }
        Ok(())
    }
}

impl ServerCertVerifier for PeerCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        self.check_cert_shape(end_entity)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

impl ClientCertVerifier for PeerCertVerifier {
    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, TlsError> {
        self.check_cert_shape(end_entity)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Our own key is always ECDSA (`identity.rs`). Without the rest of `ring`, the program is 30 KB smaller. What others sign
/// with is not touched by this: many phones have an RSA key.
#[derive(Debug)]
struct OwnKey;

impl KeyProvider for OwnKey {
    fn load_private_key(
        &self,
        key: PrivateKeyDer<'static>,
    ) -> Result<Arc<dyn SigningKey>, rustls::Error> {
        rustls::crypto::ring::sign::any_ecdsa_type(&key)
    }
}

fn ring_provider() -> Arc<CryptoProvider> {
    // Plan 02 and docs/architecture.md 4.2 mandate rustls with the `ring` provider (no aws-lc-rs).
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    Arc::new(CryptoProvider {
        key_provider: &OwnKey,
        ..provider
    })
}

pub fn build_server_config(
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
) -> Result<Arc<ServerConfig>, TlsError> {
    let provider = ring_provider();
    let verifier = Arc::new(PeerCertVerifier {
        provider: Arc::clone(&provider),
    });
    let cfg = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![cert], key)?;
    Ok(Arc::new(cfg))
}

pub fn build_client_config(
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
) -> Result<Arc<ClientConfig>, TlsError> {
    let provider = ring_provider();
    let verifier = Arc::new(PeerCertVerifier {
        provider: Arc::clone(&provider),
    });
    let cfg = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![cert], key)?;
    Ok(Arc::new(cfg))
}

pub fn peer_server_name(ip: IpAddr) -> ServerName<'static> {
    ServerName::IpAddress(ip.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity;

    #[test]
    fn cert_helpers_match_generated_identity() {
        let (device_id, _key_pem, cert_pem, spki_der) =
            identity::generate_self_signed().expect("generate identity");
        let cert_der = identity::parse_cert_pem(&cert_pem).expect("parse cert pem");
        assert_eq!(cert_device_id(cert_der.as_ref()), Some(device_id));
        assert_eq!(cert_spki_der(cert_der.as_ref()), spki_der);
    }

    #[derive(Debug)]
    struct EveryKey;

    impl KeyProvider for EveryKey {
        fn load_private_key(
            &self,
            key: PrivateKeyDer<'static>,
        ) -> Result<Arc<dyn SigningKey>, rustls::Error> {
            rustls::crypto::ring::sign::any_supported_type(&key)
        }
    }

    /// As many phones have one. We call it, and it calls us.
    #[test]
    fn a_device_with_an_rsa_key_can_connect() {
        const RSA: &str = include_str!("../tests/fixtures/rsa.pem");
        let theirs = || {
            let cert = identity::parse_cert_pem(RSA).expect("a certificate");
            (cert, identity::parse_key_pem(RSA).expect("a key"))
        };
        let ours = || {
            let (_, key, cert, _) = identity::generate_self_signed().expect("identity");
            let cert = identity::parse_cert_pem(&cert).expect("a certificate");
            (cert, identity::parse_key_pem(&key).expect("a key"))
        };
        for we_call in [true, false] {
            let verifier = Arc::new(PeerCertVerifier {
                provider: ring_provider(),
            });
            let theirs = theirs();
            let every_key = Arc::new(CryptoProvider {
                key_provider: &EveryKey,
                ..CryptoProvider::clone(&ring_provider())
            });
            let (client, server) = if we_call {
                let server = ServerConfig::builder_with_provider(every_key)
                    .with_safe_default_protocol_versions()
                    .expect("versions")
                    .with_client_cert_verifier(verifier)
                    .with_single_cert(vec![theirs.0], theirs.1);
                let (cert, key) = ours();
                (
                    build_client_config(cert, key),
                    Arc::new(server.expect("rsa")),
                )
            } else {
                let client = ClientConfig::builder_with_provider(every_key)
                    .with_safe_default_protocol_versions()
                    .expect("versions")
                    .dangerous()
                    .with_custom_certificate_verifier(verifier)
                    .with_client_auth_cert(vec![theirs.0], theirs.1);
                let (cert, key) = ours();
                let server = build_server_config(cert, key).expect("ours");
                (Ok(Arc::new(client.expect("rsa"))), server)
            };
            let name = peer_server_name([127, 0, 0, 1].into());
            let client = client.expect("a client");
            let mut client = rustls::ClientConnection::new(client, name).expect("a client");
            let mut server = rustls::ServerConnection::new(server).expect("a server");
            for _ in 0..4 {
                let mut there = Vec::new();
                while client.wants_write() {
                    client.write_tls(&mut there).expect("write");
                }
                let mut there = &there[..];
                while !there.is_empty() {
                    server.read_tls(&mut there).expect("read");
                    server.process_new_packets().expect("it is taken");
                }
                let mut back = Vec::new();
                while server.wants_write() {
                    server.write_tls(&mut back).expect("write");
                }
                let mut back = &back[..];
                while !back.is_empty() {
                    client.read_tls(&mut back).expect("read");
                    client.process_new_packets().expect("it is taken");
                }
            }
            assert!(!client.is_handshaking() && !server.is_handshaking());
        }
    }

    /// Not the name of the one who signed it: a certificate of ours has the same name in both places.
    #[test]
    fn the_name_is_that_of_the_subject() {
        let named = |name: &str| {
            let mut params = rcgen::CertificateParams::default();
            params.distinguished_name = rcgen::DistinguishedName::new();
            let dn = &mut params.distinguished_name;
            dn.push(rcgen::DnType::OrganizationName, "KDE");
            dn.push(rcgen::DnType::CommonName, name);
            params
        };
        let key = rcgen::KeyPair::generate().expect("a key");
        let issuer = rcgen::Issuer::new(named("issuer"), &key);
        let cert = named("subject").signed_by(&key, &issuer).expect("signed");
        assert_eq!(cert_device_id(cert.der()).as_deref(), Some("subject"));
        let cut = &cert.der()[..cert.der().len() - 1];
        assert_eq!((cert_device_id(cut), cert_spki_der(cut)), (None, vec![]));
        // Version 1, which rustls refuses: there the parts before the subject are others.
        let mut old = cert.der().to_vec();
        let version = old.windows(5).position(|part| part == [0xA0, 3, 2, 1, 2]);
        old[version.expect("version 3") + 4] = 0;
        assert_eq!((cert_device_id(&old), cert_spki_der(&old)), (None, vec![]));
    }

    #[test]
    fn cert_helpers_reject_garbage() {
        assert_eq!(cert_device_id(b"not a cert"), None);
        assert!(cert_spki_der(b"not a cert").is_empty());
    }
}
