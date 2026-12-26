// SPDX-License-Identifier: GPL-3.0-only

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use log::warn;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::colour::{self, Colour};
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
    /// The IDs of the features that it may use, also those that this version does not know.
    /// `None`: saved by a version in which one switch counted for all devices.
    pub allow: Option<Vec<String>>,
    /// The user's own name for it, cleaned as one from the network.
    pub label: Option<String>,
    /// Picked here. It counts only for a device that tells no colour of its own.
    pub colour: Option<&'static str>,
    /// Its own one, as it told us last.
    pub own_colour: Option<Colour>,
    /// When it was last connected, in seconds.
    pub last_seen: Option<i64>,
    /// Nobody here has chosen where it stands, or both said the same last. So its place follows what it tells. Not
    /// in a record of an older version: there somebody may have chosen.
    pub follows: bool,
}

impl TrustedDevice {
    /// Its name for people.
    pub fn shown_name(&self) -> &str {
        self.label.as_ref().unwrap_or(&self.device_name)
    }

    pub fn shown_colour(&self) -> Option<&'static str> {
        self.own_colour.map(|own| own.name).or(self.colour)
    }
}

#[derive(Serialize)]
struct TrustRecord<'a> {
    #[serde(rename = "deviceId")]
    device_id: &'a str,
    #[serde(rename = "deviceName")]
    device_name: &'a str,
    #[serde(rename = "deviceType")]
    device_type: &'a str,
    #[serde(rename = "protocolVersion")]
    protocol_version: u16,
    certificate: &'a str,
    #[serde(rename = "pairedAt")]
    paired_at: i64,
    #[serde(rename = "lastAddress", skip_serializing_if = "Option::is_none")]
    last_address: Option<String>,
    allow: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    colour: Option<&'a str>,
    #[serde(rename = "ownColour", skip_serializing_if = "Option::is_none")]
    own_colour: Option<Map<String, Value>>,
    #[serde(rename = "lastSeen", skip_serializing_if = "Option::is_none")]
    last_seen: Option<i64>,
    #[serde(rename = "placeFollows")]
    follows: bool,
}

pub struct TrustStore {
    dir: PathBuf,
    devices: BTreeMap<String, TrustedDevice>,
    /// A `last_seen` from then on is not on the disk yet.
    loaded_at: i64,
}

impl TrustStore {
    #[expect(
        clippy::too_many_lines,
        reason = "one check of a file after the other, each with its own line in the log"
    )]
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
            let rec: Value = match serde_json::from_str(&contents) {
                Ok(r) => r,
                Err(e) => {
                    warn!("failed to parse {}: {e}; skipping", path.display());
                    continue;
                }
            };
            let text = |field: &str| rec[field].as_str().map(str::to_owned);
            let version = rec["protocolVersion"].as_u64();
            let (
                Some(device_id),
                Some(device_name),
                Some(device_type),
                Some(cert_pem),
                Some(protocol_version),
                Some(paired_at),
            ) = (
                text("deviceId"),
                text("deviceName"),
                text("deviceType"),
                text("certificate"),
                version.and_then(|v| u16::try_from(v).ok()),
                rec["pairedAt"].as_i64(),
            )
            else {
                warn!(
                    "failed to parse {}: a field is missing; skipping",
                    path.display()
                );
                continue;
            };
            if device_id != stem || !packet::is_valid_device_id(&device_id) {
                warn!(
                    "trust record {} deviceId does not match filename; skipping",
                    path.display()
                );
                continue;
            }
            let cert_der = match CertificateDer::from_pem_slice(cert_pem.as_bytes()) {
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
            if cn.as_deref() != Some(device_id.as_str()) {
                warn!(
                    "trust record {} certificate CN does not match deviceId; skipping",
                    path.display()
                );
                continue;
            }
            // What cannot be read from here on costs the field, and not the pairing.
            let ids = |ids: &Value| {
                let ids = ids.as_array().into_iter().flatten();
                ids.filter_map(Value::as_str).map(str::to_owned).collect()
            };
            let device = TrustedDevice {
                device_name: packet::sanitize_name(&device_name),
                device_type,
                protocol_version,
                cert_der: cert_der.as_ref().to_vec(),
                cert_pem,
                paired_at,
                last_address: rec["lastAddress"].as_str().and_then(|a| a.parse().ok()),
                // What is not a list allows nothing.
                allow: rec.get("allow").map(ids),
                label: (rec["label"].as_str())
                    .map(packet::sanitize_name)
                    .filter(|label| !label.is_empty()),
                colour: colour::named(&rec["colour"]),
                own_colour: rec["ownColour"].as_object().and_then(Colour::read),
                last_seen: rec["lastSeen"].as_i64(),
                follows: rec["placeFollows"] == true,
                device_id: device_id.clone(),
            };
            devices.insert(device_id, device);
        }

        Ok(Self {
            dir,
            devices,
            loaded_at: packet::now_secs(),
        })
    }

    pub fn get(&self, device_id: &str) -> Option<&TrustedDevice> {
        self.devices.get(device_id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &TrustedDevice> {
        self.devices.values()
    }

    /// Lets a device use features, or takes them away. Allowing changes nothing if it cannot be
    /// saved. Denying works even then, until the program starts again.
    pub fn set_allowed(&mut self, device_id: &str, ids: &[&str], on: bool) -> io::Result<()> {
        let Some(mut dev) = self.devices.get(device_id).cloned() else {
            return Err(io::ErrorKind::NotFound.into());
        };
        let allow = dev.allow.get_or_insert_default();
        allow.retain(|id| !ids.contains(&id.as_str()));
        if on {
            allow.extend(ids.iter().map(|id| (*id).to_owned()));
            return self.save(dev);
        }
        self.keep(dev)
    }

    /// It was here until now. Only in memory: a device that leaves must not wait for the disk.
    pub fn seen(&mut self, device_id: &str) {
        if let Some(device) = self.devices.get_mut(device_id) {
            device.last_seen = Some(packet::now_secs());
        }
    }

    /// When the daemon stops.
    pub fn save_seen(&mut self) {
        let is_new = |d: &&TrustedDevice| d.last_seen >= Some(self.loaded_at);
        let new: Vec<TrustedDevice> = self.devices.values().filter(is_new).cloned().collect();
        for device in new {
            // A file that somebody took away to end the trust must not come back.
            if self.device_path(&device.device_id).exists()
                && let Err(e) = self.save(device)
            {
                warn!("failed to save when a device was here: {e}");
            }
        }
    }

    /// Like [`Self::save`], but the change counts until the next start also if it cannot be saved.
    pub fn keep(&mut self, dev: TrustedDevice) -> io::Result<()> {
        self.devices.insert(dev.device_id.clone(), dev.clone());
        self.save(dev)
    }

    pub fn save(&mut self, dev: TrustedDevice) -> io::Result<()> {
        let path = self.device_path(&dev.device_id);
        let rec = TrustRecord {
            device_id: &dev.device_id,
            device_name: &dev.device_name,
            device_type: &dev.device_type,
            protocol_version: dev.protocol_version,
            certificate: &dev.cert_pem,
            paired_at: dev.paired_at,
            last_address: dev.last_address.map(|a| a.to_string()),
            // Always there, so that the old switches count only once.
            allow: dev.allow.as_deref().unwrap_or_default(),
            label: dev.label.as_deref(),
            colour: dev.colour,
            own_colour: dev.own_colour.map(Colour::json),
            last_seen: dev.last_seen,
            follows: dev.follows,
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
pub(crate) mod tests {
    use super::*;
    use crate::identity;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    /// A paired laptop. Its certificate is only good enough for memory.
    pub(crate) fn device(id: &str, allow: &[&str]) -> TrustedDevice {
        TrustedDevice {
            device_id: id.to_owned(),
            device_name: "Laptop".to_owned(),
            device_type: "laptop".to_owned(),
            protocol_version: 8,
            cert_der: Vec::new(),
            cert_pem: String::new(),
            paired_at: 0,
            last_address: None,
            allow: Some(allow.iter().map(|id| (*id).to_owned()).collect()),
            label: None,
            colour: None,
            own_colour: None,
            last_seen: None,
            follows: false,
        }
    }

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
                allow: Some(vec!["clipboard".to_owned(), "of-the-future".to_owned()]),
                label: Some("Mine".to_owned()),
                colour: Some("plum"),
                own_colour: Colour::read(
                    &serde_json::from_str(r#"{"colour": "sky", "picked": true}"#).unwrap(),
                ),
                last_seen: Some(1797865999),
                follows: true,
            })
            .expect("save");

        let file_path = tmp.path().join("trusted").join(format!("{id}.json"));
        #[cfg(unix)]
        let dir_mode = fs::metadata(tmp.path().join("trusted"))
            .expect("stat dir")
            .permissions()
            .mode()
            & 0o777;
        #[cfg(unix)]
        let file_mode = fs::metadata(&file_path)
            .expect("stat file")
            .permissions()
            .mode()
            & 0o777;
        #[cfg(unix)]
        assert_eq!(dir_mode, 0o700);
        #[cfg(unix)]
        assert_eq!(file_mode, 0o600);

        let reloaded = TrustStore::load(tmp.path()).expect("reload");
        let dev = reloaded.get(&id).expect("device loaded");
        assert_eq!(dev.device_name, "Phone");
        assert_eq!(dev.device_type, "phone");
        assert_eq!(dev.protocol_version, 8);
        assert_eq!(dev.paired_at, 1797865371);
        assert_eq!(dev.cert_der, cert_der.as_ref());
        assert_eq!(dev.last_address, Some(Ipv4Addr::new(10, 0, 0, 7)));
        assert_eq!(
            (dev.shown_name(), dev.last_seen),
            ("Mine", Some(1797865999))
        );
        assert_eq!(
            (dev.colour, dev.shown_colour()),
            (Some("plum"), Some("sky"))
        );
        assert_eq!(dev.own_colour.map(|own| own.picked), Some(true));
        assert!(dev.follows);

        let saved = fs::read_to_string(&file_path).expect("read");
        for other in ["\"fd00::1\"", "\"10.0.0.7:1716\"", "5", "null"] {
            fs::write(&file_path, saved.replace("\"10.0.0.7\"", other)).expect("write");
            let store = TrustStore::load(tmp.path()).expect("reload");
            let dev = store.get(&id).expect("still paired");
            assert_eq!(dev.last_address, None, "{other}");
        }

        // The same for what the user calls it. A label is cleaned again: the file can be edited.
        for (field, wrong) in [
            ("label", serde_json::json!("\u{1b}\u{202e} ")),
            ("label", serde_json::json!(5)),
            ("colour", serde_json::json!("pink")),
            ("ownColour", serde_json::json!({ "colour": "pink" })),
            ("ownColour", serde_json::json!("sky")),
            ("lastSeen", serde_json::json!("today")),
        ] {
            let mut file: Value = serde_json::from_str(&saved).expect("JSON");
            file[field] = wrong;
            fs::write(&file_path, file.to_string()).expect("write");
            let store = TrustStore::load(tmp.path()).expect("reload");
            let dev = store.get(&id).expect("still paired");
            let left = [
                dev.label.is_some(),
                dev.colour.is_some(),
                dev.own_colour.is_some(),
                dev.last_seen.is_some(),
            ];
            let expected = ["label", "colour", "ownColour", "lastSeen"].map(|name| name != field);
            assert_eq!(left, expected, "{field}");
        }

        // A choice that cannot be read is lost, and the pairing is not.
        let choice = |store: &TrustStore| store.get(&id).expect("still paired").allow.clone();
        let both = vec!["clipboard".to_owned(), "of-the-future".to_owned()];
        assert_eq!(choice(&reloaded), Some(both));
        let mut file: Value = serde_json::from_str(&saved).expect("JSON");
        for (allow, read) in [
            (serde_json::json!("clipboard"), &[][..]),
            (serde_json::json!(null), &[]),
            (serde_json::json!({ "clipboard": true }), &[]),
            (serde_json::json!([]), &[]),
            (serde_json::json!([1, "files-send", null]), &["files-send"]),
        ] {
            file["allow"] = allow;
            fs::write(&file_path, file.to_string()).expect("write");
            let read = read.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
            let store = TrustStore::load(tmp.path()).expect("reload");
            assert_eq!(choice(&store), Some(read), "{}", file["allow"]);
        }
        file.as_object_mut().expect("object").remove("allow");
        fs::write(&file_path, file.to_string()).expect("write");
        let store = TrustStore::load(tmp.path()).expect("reload");
        assert_eq!(choice(&store), None, "of an older version");

        let mut store = reloaded;
        store.remove(&id).expect("remove");
        assert!(!file_path.exists());
        assert!(store.get(&id).is_none());
    }

    #[test]
    fn allowing_needs_the_disk_and_denying_does_not() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (id, _, cert_pem, _) = identity::generate_self_signed().expect("gen");
        let mut store = TrustStore::load(tmp.path()).expect("load");
        assert!(store.set_allowed(&id, &["a"], true).is_err(), "not paired");
        let mut dev = device(&id, &[]);
        (dev.cert_pem, dev.allow) = (cert_pem, None);
        store.save(dev).expect("save");
        let choice = |store: &TrustStore| store.get(&id).and_then(|d| d.allow.clone());
        let list = |ids: &[&str]| Some(ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>());
        let reload = || choice(&TrustStore::load(tmp.path()).expect("reload"));
        assert_eq!(reload(), list(&[]), "always written");

        store.set_allowed(&id, &["a", "b"], true).expect("allow");
        store.set_allowed(&id, &["b", "c"], true).expect("allow");
        assert_eq!(choice(&store), list(&["a", "b", "c"]), "each once");
        store.set_allowed(&id, &["b", "x"], false).expect("deny");
        assert_eq!(
            (choice(&store), reload()),
            (list(&["a", "c"]), list(&["a", "c"]))
        );

        fs::remove_dir_all(tmp.path().join("trusted")).expect("remove");
        fs::write(tmp.path().join("trusted"), "").expect("a file in its place");
        store.set_allowed(&id, &["b"], true).expect_err("no folder");
        assert_eq!(choice(&store), list(&["a", "c"]));
        store
            .set_allowed(&id, &["a"], false)
            .expect_err("no folder");
        assert_eq!(choice(&store), list(&["c"]));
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
