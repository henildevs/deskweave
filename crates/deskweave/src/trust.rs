// SPDX-License-Identifier: GPL-3.0-only

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use log::warn;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::{fsutil, packet, tls};

#[derive(Debug, Clone)]
pub struct TrustedDevice {
    pub device_id: String,
    pub device_name: String,
    pub device_type: String,
    pub protocol_version: u16,
    pub cert_der: Vec<u8>,
    pub cert_pem: String,
    pub paired_at: i64,
    /// Where it was last connected. We announce ourselves there too, see `announce_targets`.
    pub last_address: Option<Ipv4Addr>,
}

#[derive(Serialize, Deserialize)]
struct TrustRecord {
    #[serde(rename = "deviceId")]
    device_id: String,
    #[serde(rename = "deviceName")]
    device_name: String,
    #[serde(rename = "deviceType")]
    device_type: String,
    #[serde(rename = "protocolVersion")]
    protocol_version: u16,
    certificate: String,
    #[serde(rename = "pairedAt")]
    paired_at: i64,
    #[serde(
        rename = "lastAddress",
        default,
        deserialize_with = "address_or_none",
        skip_serializing_if = "Option::is_none"
    )]
    last_address: Option<Ipv4Addr>,
}

/// What cannot be read costs the address, and not the pairing.
fn address_or_none<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Ipv4Addr>, D::Error> {
    let value = Value::deserialize(from)?;
    Ok(value.as_str().and_then(|s| s.parse().ok()))
}

pub struct TrustStore {
    dir: PathBuf,
    devices: BTreeMap<String, TrustedDevice>,
}

impl TrustStore {
    pub fn load(data_dir: &Path) -> io::Result<Self> {
        let dir = data_dir.join("trusted");
        fsutil::ensure_private_dir(&dir)?;

        let mut devices = BTreeMap::new();
        for entry in fs::read_dir(&dir)? {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    warn!("failed to read trust directory entry: {e}");
                    continue;
                }
            };
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let contents = match fs::read_to_string(&path) {
                Ok(c) => c,
                Err(e) => {
                    warn!("failed to read {}: {e}; skipping", path.display());
                    continue;
                }
            };
            let rec: TrustRecord = match serde_json::from_str(&contents) {
                Ok(r) => r,
                Err(e) => {
                    warn!("failed to parse {}: {e}; skipping", path.display());
                    continue;
                }
            };
            if rec.device_id != stem || !packet::is_valid_device_id(&rec.device_id) {
                warn!(
                    "trust record {} deviceId does not match filename; skipping",
                    path.display()
                );
                continue;
            }
            let cert_der = match CertificateDer::from_pem_slice(rec.certificate.as_bytes()) {
                Ok(c) => c,
                Err(e) => {
                    warn!(
                        "trust record {} has invalid certificate PEM: {e}; skipping",
                        path.display()
                    );
                    continue;
                }
            };
            let cn = tls::cert_device_id(cert_der.as_ref());
            if cn.as_deref() != Some(rec.device_id.as_str()) {
                warn!(
                    "trust record {} certificate CN does not match deviceId; skipping",
                    path.display()
                );
                continue;
            }
            devices.insert(
                rec.device_id.clone(),
                TrustedDevice {
                    device_id: rec.device_id,
                    device_name: packet::sanitize_name(&rec.device_name),
                    device_type: rec.device_type,
                    protocol_version: rec.protocol_version,
                    cert_der: cert_der.as_ref().to_vec(),
                    cert_pem: rec.certificate,
                    paired_at: rec.paired_at,
                    last_address: rec.last_address,
                },
            );
        }

        Ok(Self { dir, devices })
    }

    pub fn get(&self, device_id: &str) -> Option<&TrustedDevice> {
        self.devices.get(device_id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &TrustedDevice> {
        self.devices.values()
    }

    pub fn save(&mut self, dev: TrustedDevice) -> io::Result<()> {
        let path = self.device_path(&dev.device_id);
        let rec = TrustRecord {
            device_id: dev.device_id.clone(),
            device_name: dev.device_name.clone(),
            device_type: dev.device_type.clone(),
            protocol_version: dev.protocol_version,
            certificate: dev.cert_pem.clone(),
            paired_at: dev.paired_at,
            last_address: dev.last_address,
        };
        let bytes = serde_json::to_vec_pretty(&rec)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        fsutil::write_private(&path, &bytes)?;
        self.devices.insert(dev.device_id.clone(), dev);
        Ok(())
    }

    pub fn remove(&mut self, device_id: &str) -> io::Result<()> {
        self.devices.remove(device_id);
        let path = self.device_path(device_id);
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn device_path(&self, device_id: &str) -> PathBuf {
        self.dir.join(format!("{device_id}.json"))
    }
}

/// Encodes DER certificate bytes as a PEM `CERTIFICATE` block with standard 64-char lines.
pub fn der_to_cert_pem(der: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut b64 = String::with_capacity(der.len().div_ceil(3) * 4);
    for chunk in der.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let n = (b0 << 16) | (b1 << 8) | b2;
        b64.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        b64.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            b64.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            b64.push('=');
        }
        if chunk.len() > 2 {
            b64.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            b64.push('=');
        }
    }

    let mut pem = String::from("-----BEGIN CERTIFICATE-----\n");
    for line in b64.as_bytes().chunks(64) {
        if let Ok(s) = std::str::from_utf8(line) {
            pem.push_str(s);
            pem.push('\n');
        }
    }
    pem.push_str("-----END CERTIFICATE-----\n");
    pem
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn save_load_remove_and_permissions() {
        let tmp = tempfile::Builder::new()
            .prefix("dw-trust")
            .tempdir()
            .expect("tempdir");
        let (id, _key_pem, cert_pem, _spki) = identity::generate_self_signed().expect("gen");
        let cert_der = identity::parse_cert_pem(&cert_pem).expect("parse cert");

        // Ensure our PEM encoder round-trips cleanly.
        let re_pem = der_to_cert_pem(cert_der.as_ref());
        let re_der = identity::parse_cert_pem(&re_pem).expect("parse re-encoded pem");
        assert_eq!(re_der.as_ref(), cert_der.as_ref());

        let mut store = TrustStore::load(tmp.path()).expect("load empty");
        store
            .save(TrustedDevice {
                device_id: id.clone(),
                device_name: "Phone".to_owned(),
                device_type: "phone".to_owned(),
                protocol_version: 8,
                cert_der: cert_der.as_ref().to_vec(),
                cert_pem: cert_pem.clone(),
                paired_at: 1797865371,
                last_address: Some(Ipv4Addr::new(10, 0, 0, 7)),
            })
            .expect("save");

        let file_path = tmp.path().join("trusted").join(format!("{id}.json"));
        let dir_mode = fs::metadata(tmp.path().join("trusted"))
            .expect("stat dir")
            .permissions()
            .mode()
            & 0o777;
        let file_mode = fs::metadata(&file_path)
            .expect("stat file")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);

        let reloaded = TrustStore::load(tmp.path()).expect("reload");
        let dev = reloaded.get(&id).expect("device loaded");
        assert_eq!(dev.device_name, "Phone");
        assert_eq!(dev.device_type, "phone");
        assert_eq!(dev.protocol_version, 8);
        assert_eq!(dev.paired_at, 1797865371);
        assert_eq!(dev.cert_der, cert_der.as_ref());
        assert_eq!(dev.last_address, Some(Ipv4Addr::new(10, 0, 0, 7)));

        let saved = fs::read_to_string(&file_path).expect("read");
        for other in ["\"fd00::1\"", "\"10.0.0.7:1716\"", "5", "null"] {
            fs::write(&file_path, saved.replace("\"10.0.0.7\"", other)).expect("write");
            let store = TrustStore::load(tmp.path()).expect("reload");
            let dev = store.get(&id).expect("still paired");
            assert_eq!(dev.last_address, None, "{other}");
        }

        let mut store = reloaded;
        store.remove(&id).expect("remove");
        assert!(!file_path.exists());
        assert!(store.get(&id).is_none());
    }

    #[test]
    fn mismatched_cn_is_skipped_and_kept_on_disk() {
        let tmp = tempfile::Builder::new()
            .prefix("dw-trust-bad")
            .tempdir()
            .expect("tempdir");
        let (cert_id, _key_pem, cert_pem, _spki) = identity::generate_self_signed().expect("gen");
        let other_id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert_ne!(cert_id, other_id);

        let trusted_dir = tmp.path().join("trusted");
        fs::create_dir_all(&trusted_dir).expect("mkdir");
        let path = trusted_dir.join(format!("{other_id}.json"));
        let rec = serde_json::json!({
            "deviceId": other_id,
            "deviceName": "Spoof",
            "deviceType": "phone",
            "protocolVersion": 8,
            "certificate": cert_pem,
            "pairedAt": 1797865371
        });
        fs::write(&path, serde_json::to_vec(&rec).expect("encode")).expect("write");

        let store = TrustStore::load(tmp.path()).expect("load");
        assert!(
            store.get(other_id).is_none(),
            "mismatched CN must be skipped"
        );
        assert!(path.exists(), "bad trust file must not be deleted");
    }
}
