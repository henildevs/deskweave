// SPDX-License-Identifier: GPL-3.0-only

use deskweave_core::name;
use deskweave_core::screen_line::base64;
use std::error::Error;
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use log::warn;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{ECDSA_P384_SHA384_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use x509_cert::der::Encode;
use x509_cert::time::Time;

use crate::colour::Colour;
use crate::few::FewMap;
use crate::{fsutil, packet, tls};

pub const DEVICE_TYPE: &str = "desktop";
const DEFAULT_DEVICE_NAME: &str = name!();
const DAY_SECS: u64 = 24 * 60 * 60;

#[derive(Debug)]
pub struct IdentityError(pub String);

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for IdentityError {}

pub struct Identity {
    pub device_id: String,
    pub device_name: String,
    pub device_type: &'static str,
    pub cert_der: CertificateDer<'static>,
    pub key_der: PrivateKeyDer<'static>,
    pub spki_der: Vec<u8>,
}

pub const DEFAULT_MAX_IMAGE_MB: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipboardConfig {
    pub receive: bool,
    pub send: bool,
    pub images_receive: bool,
    pub images_send: bool,
    pub send_concealed: bool,
    pub max_image_mb: u32,
}

impl Default for ClipboardConfig {
    fn default() -> Self {
        Self {
            receive: false,
            send: false,
            images_receive: false,
            images_send: false,
            send_concealed: false,
            max_image_mb: DEFAULT_MAX_IMAGE_MB,
        }
    }
}

impl ClipboardConfig {
    pub fn sync(&self) -> bool {
        self.receive || self.send
    }

    pub fn images(&self) -> bool {
        self.images_receive || self.images_send
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KvmConfig {
    pub receive: bool,
    pub send: bool,
    /// Edge to device ID.
    pub neighbours: FewMap<String, String>,
    pub cross_modifier: String,
    /// Control and Command (Super) change places in what another computer types here. In a file it is of a version in which
    /// one switch counted for all.
    pub swap_control: bool,
    /// For these devices. No setting, as `drags`.
    #[serde(skip)]
    pub swaps: Vec<String>,
    /// The devices that may get dragged files. No setting: [`crate::features::Features::config`] fills it.
    #[serde(skip)]
    pub drags: Vec<String>,
    /// Everything is off for now. No setting either.
    #[serde(skip)]
    pub paused: bool,
}

impl Default for KvmConfig {
    fn default() -> Self {
        Self {
            receive: false,
            send: false,
            neighbours: FewMap::default(),
            cross_modifier: "none".to_owned(),
            swap_control: false,
            swaps: Vec::new(),
            drags: Vec::new(),
            paused: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FilesConfig {
    #[serde(default)]
    pub receive: bool,
    #[serde(default)]
    pub send: bool,
    #[serde(default)]
    pub drag: bool,
    /// Empty: Downloads.
    #[serde(default)]
    pub folder: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NotificationsConfig {
    #[serde(default)]
    pub receive: bool,
}

pub const LOOKS: [&str; 3] = ["system", "light", "dark"];

#[derive(Clone, PartialEq)]
pub struct Config {
    /// Counts from the next start; until then the other devices know the one of the [`Identity`].
    pub name: String,
    /// One of [`LOOKS`], for the window.
    pub look: String,
    pub colour: Colour,
    /// Everything is off for now.
    pub paused: bool,
    pub announce_to: Vec<String>,
    pub mdns: bool,
    pub icon: bool,
    pub arrivals: bool,
    /// Somebody was asked, or has decided, whether Weave starts at login.
    pub login_asked: bool,
    pub clipboard: ClipboardConfig,
    pub files: FilesConfig,
    pub kvm: KvmConfig,
    pub notifications: NotificationsConfig,
    /// Whether anybody may use these. No settings: [`crate::features::Features::config`] fills them.
    pub screen_look: bool,
    pub screen_show: bool,
    /// The file, if it cannot be read. Then these are the defaults, and nothing can be saved.
    pub unread: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            name: String::new(),
            look: LOOKS[0].to_owned(),
            colour: Colour::first(""),
            paused: false,
            announce_to: Vec::new(),
            mdns: true,
            icon: true,
            arrivals: true,
            login_asked: false,
            clipboard: ClipboardConfig::default(),
            files: FilesConfig::default(),
            kvm: KvmConfig::default(),
            notifications: NotificationsConfig::default(),
            screen_look: false,
            screen_show: false,
            unread: None,
        }
    }
}

fn default_on() -> bool {
    true
}

fn default_max_image_mb() -> u32 {
    DEFAULT_MAX_IMAGE_MB
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
struct ClipboardConfigFile {
    #[serde(default)]
    sync: bool,
    #[serde(rename = "sendConcealed", default)]
    send_concealed: bool,
    #[serde(default)]
    images: bool,
    #[serde(rename = "maxImageMB", default = "default_max_image_mb")]
    max_image_mb: u32,
}

impl Default for ClipboardConfigFile {
    fn default() -> Self {
        Self {
            sync: false,
            send_concealed: false,
            images: false,
            max_image_mb: DEFAULT_MAX_IMAGE_MB,
        }
    }
}

#[derive(Deserialize)]
struct ConfigFile {
    #[serde(rename = "deviceName")]
    device_name: Option<String>,
    look: Option<String>,
    #[serde(default)]
    colour: Value,
    #[serde(default)]
    paused: bool,
    #[serde(rename = "announceTo", default)]
    announce_to: Vec<String>,
    #[serde(default = "default_on")]
    mdns: bool,
    #[serde(default = "default_on")]
    icon: bool,
    #[serde(default = "default_on")]
    arrivals: bool,
    #[serde(rename = "loginAsked", default)]
    login_asked: bool,
    #[serde(default)]
    clipboard: ClipboardConfigFile,
    #[serde(default)]
    files: FilesConfig,
    #[serde(default)]
    kvm: KvmConfig,
    #[serde(default)]
    notifications: NotificationsConfig,
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn parse_cert_pem(pem: &str) -> Result<CertificateDer<'static>, IdentityError> {
    CertificateDer::from_pem_slice(pem.as_bytes())
        .map_err(|e| IdentityError(format!("invalid certificate PEM: {e}")))
}

pub fn parse_key_pem(pem: &str) -> Result<PrivateKeyDer<'static>, IdentityError> {
    PrivateKeyDer::from_pem_slice(pem.as_bytes())
        .map_err(|e| IdentityError(format!("invalid private key PEM: {e}")))
}

// What a certificate is built of (RFC 5280), each with its DER tag.
const NUMBER: u8 = 0x02;
const BITS: u8 = 0x03;
const TEXT: u8 = 0x0c;
const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;
const VERSION: u8 = 0xa0;
const COMMON_NAME: &[u8] = b"\x06\x03\x55\x04\x03";
const ORGANIZATION: &[u8] = b"\x06\x03\x55\x04\x0a";
const ORGANIZATIONAL_UNIT: &[u8] = b"\x06\x03\x55\x04\x0b";
const EC_PUBLIC_KEY: &[u8] = b"\x06\x07\x2a\x86\x48\xce\x3d\x02\x01";
const SECP384R1: &[u8] = b"\x06\x05\x2b\x81\x04\x00\x22";
const ECDSA_WITH_SHA384: &[u8] = b"\x06\x08\x2a\x86\x48\xce\x3d\x04\x03\x03";

/// The parts one after the other, with their tag and length in front.
fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let content = parts.concat();
    let length = content.len().to_be_bytes();
    let length = &length[length.iter().take_while(|b| **b == 0).count()..];
    let mut out = vec![tag];
    if content.len() < 0x80 {
        out.push(length.first().copied().unwrap_or(0));
    } else {
        out.push(0x80 | length.len() as u8);
        out.extend(length);
    }
    out.extend(content);
    out
}

/// The bytes as text, in lines of 64 characters.
pub(crate) fn pem(what: &str, der: &[u8]) -> String {
    let mut out = format!("-----BEGIN {what}-----\n");
    for line in der.chunks(48) {
        out += &base64(line);
        out.push('\n');
    }
    out + &format!("-----END {what}-----\n")
}

/// Generates a fresh device ID, P-384 keypair (PKCS#8 PEM), self-signed certificate PEM,
/// and returns `(device_id, key_pem, cert_pem, spki_der)`.
pub fn generate_self_signed() -> Result<(String, String, String, Vec<u8>), IdentityError> {
    generate_at(SystemTime::now())
}

fn generate_at(now: SystemTime) -> Result<(String, String, String, Vec<u8>), IdentityError> {
    let failed = |what: &str| IdentityError(format!("failed to generate {what}"));
    let rng = SystemRandom::new();
    let mut id_bytes = [0u8; 16];
    rng.fill(&mut id_bytes)
        .map_err(|_| failed("a random device ID"))?;
    let device_id = hex_lower(&id_bytes);

    let algorithm = &ECDSA_P384_SHA384_ASN1_SIGNING;
    let key = EcdsaKeyPair::generate_pkcs8(algorithm, &rng).map_err(|_| failed("a P-384 key"))?;
    let pair = EcdsaKeyPair::from_pkcs8(algorithm, key.as_ref(), &rng)
        .map_err(|e| failed(&format!("a P-384 key: {e}")))?;

    let mut serial = [0u8; 20];
    rng.fill(&mut serial)
        .map_err(|_| failed("a serial number"))?;
    // Not negative, and no zeros in front.
    serial[0] = serial[0] & 0x7f | 0x40;

    let time = |time: SystemTime| Time::try_from(time)?.to_der();
    let year = Duration::from_secs(365 * DAY_SECS);
    // A computer without a battery for its clock starts in 1970, and there is no date before that.
    let from = now.checked_sub(year).unwrap_or(SystemTime::UNIX_EPOCH);
    let (from, to) = time(from.max(SystemTime::UNIX_EPOCH))
        .and_then(|from| Ok((from, time(now + 10 * year)?)))
        .map_err(|e| failed(&format!("the dates of the certificate: {e}")))?;

    let part = |kind, text: &str| {
        let part = der(SEQUENCE, &[kind, &der(TEXT, &[text.as_bytes()])]);
        der(SET, &[&part])
    };
    let name = [
        part(COMMON_NAME, &device_id),
        part(ORGANIZATION, "KDE"),
        part(ORGANIZATIONAL_UNIT, "KDE Connect"),
    ];
    let name = der(SEQUENCE, &[&name.concat()]);
    let public = pair.public_key().as_ref();
    let spki_der = der(
        SEQUENCE,
        &[
            &der(SEQUENCE, &[EC_PUBLIC_KEY, SECP384R1]),
            &der(BITS, &[&[0], public]),
        ],
    );
    let signed_with = der(SEQUENCE, &[ECDSA_WITH_SHA384]);
    let content = der(
        SEQUENCE,
        &[
            &der(VERSION, &[&der(NUMBER, &[&[2]])]), // the third version
            &der(NUMBER, &[&serial]),
            &signed_with,
            &name,
            &der(SEQUENCE, &[&from, &to]),
            &name,
            &spki_der,
        ],
    );
    let signature = pair
        .sign(&rng, &content)
        .map_err(|_| failed("the signature of the certificate"))?;
    let cert = der(
        SEQUENCE,
        &[
            &content,
            &signed_with,
            &der(BITS, &[&[0], signature.as_ref()]),
        ],
    );

    let key_pem = pem("PRIVATE KEY", key.as_ref());
    Ok((device_id, key_pem, pem("CERTIFICATE", &cert), spki_der))
}

fn default_device_name() -> String {
    #[cfg(target_os = "linux")]
    let raw = fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .and_then(|s| s.lines().next().map(str::to_owned))
        .unwrap_or_default();

    #[cfg(target_os = "macos")]
    // With its whole path: macOS counts what we start as Weave, with its permissions.
    let raw = std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();

    #[cfg(windows)]
    let raw = std::env::var("COMPUTERNAME").unwrap_or_default();

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    let raw = String::new();

    let clean = packet::sanitize_name(&raw);
    if clean.is_empty() {
        DEFAULT_DEVICE_NAME.to_owned()
    } else {
        clean
    }
}

fn load_or_create_config(config_dir: &Path, device_id: &str) -> Result<Config, IdentityError> {
    let colour = Colour::first(device_id);
    let cfg_path = config_dir.join("config.json");
    if !cfg_path.exists() {
        let config = Config {
            name: default_device_name(),
            colour,
            ..Config::default()
        };
        save_section(config_dir, &config, "deviceName")?;
        return Ok(config);
    }

    // A mistake in the file must not end a pause.
    let unread = |paused| Config {
        name: default_device_name(),
        colour,
        paused,
        unread: Some(cfg_path.clone()),
        ..Config::default()
    };
    let content = match fs::read_to_string(&cfg_path) {
        Ok(c) => c,
        Err(e) => {
            warn!(
                "failed to read {}: {e}; using default name",
                cfg_path.display()
            );
            return Ok(unread(true));
        }
    };
    // From bytes, as everywhere in the service: with `from_str` the reader is in the program twice, 10 KB.
    let parsed: ConfigFile = match serde_json::from_slice(content.as_bytes()) {
        Ok(p) => p,
        Err(e) => {
            warn!(
                "invalid JSON in {}: {e}; using default name",
                cfg_path.display()
            );
            // `false` stays in the file after a pause.
            let text: String = content.split_whitespace().collect();
            let is_off = text.contains(r#""paused":false"#);
            return Ok(unread(text.contains(r#""paused""#) && !is_off));
        }
    };
    let look = parsed.look.filter(|look| LOOKS.contains(&look.as_str()));
    let mut config = Config {
        name: parsed
            .device_name
            .as_deref()
            .map(packet::sanitize_name)
            .unwrap_or_default(),
        look: look.unwrap_or_else(|| LOOKS[0].to_owned()),
        colour: (parsed.colour.as_object())
            .and_then(Colour::read)
            .unwrap_or(colour),
        paused: parsed.paused,
        announce_to: parsed.announce_to,
        mdns: parsed.mdns,
        icon: parsed.icon,
        arrivals: parsed.arrivals,
        login_asked: parsed.login_asked,
        clipboard: ClipboardConfig {
            receive: parsed.clipboard.sync,
            send: parsed.clipboard.sync,
            send_concealed: parsed.clipboard.send_concealed,
            images_receive: parsed.clipboard.images,
            images_send: parsed.clipboard.images,
            max_image_mb: parsed.clipboard.max_image_mb,
        },
        files: parsed.files.clone(),
        kvm: parsed.kvm,
        notifications: parsed.notifications,
        screen_look: false,
        screen_show: false,
        unread: None,
    };
    if config.name.is_empty() {
        warn!(
            "missing or empty deviceName in {}; using default name",
            cfg_path.display()
        );
        config.name = default_device_name();
    }
    Ok(config)
}

/// Saves one section of the settings in `config.json` atomically (`0600`), preserving every other
/// field, also unknown ones.
pub fn save_section(
    config_dir: &Path,
    config: &Config,
    section: &str,
) -> Result<(), IdentityError> {
    // Also when it can be read by now: we do not know what is in it, and would write our defaults
    // over it.
    if let Some(file) = &config.unread {
        return Err(IdentityError(format!(
            concat!(
                "{} could not be read when ",
                name!(),
                " started. Repair or delete it, then start ",
                name!(),
                " again"
            ),
            file.display()
        )));
    }
    let value = match section {
        "deviceName" => serde_json::json!(config.name),
        "look" => serde_json::json!(config.look),
        "colour" => config.colour.json().into(),
        "paused" => serde_json::json!(config.paused),
        "mdns" => serde_json::json!(config.mdns),
        "icon" => serde_json::json!(config.icon),
        "arrivals" => serde_json::json!(config.arrivals),
        "loginAsked" => serde_json::json!(config.login_asked),
        "clipboard" => serde_json::json!({
            "sync": config.clipboard.sync(),
            "sendConcealed": config.clipboard.send_concealed,
            "images": config.clipboard.images(),
            "maxImageMB": config.clipboard.max_image_mb,
        }),
        "files" => serde_json::json!(config.files),
        "kvm" => serde_json::json!(config.kvm),
        "notifications" => serde_json::json!(config.notifications),
        _ => return Err(IdentityError(format!("no settings called '{section}'"))),
    };

    let cfg_path = config_dir.join("config.json");
    let mut map = if cfg_path.exists() {
        let content = fs::read_to_string(&cfg_path)
            .map_err(|e| IdentityError(format!("failed to read {}: {e}", cfg_path.display())))?;
        let val: serde_json::Value = serde_json::from_slice(content.as_bytes())
            .map_err(|e| IdentityError(format!("invalid JSON in {}: {e}", cfg_path.display())))?;
        match val {
            serde_json::Value::Object(m) => m,
            _ => {
                return Err(IdentityError(format!(
                    "expected JSON object in {}",
                    cfg_path.display()
                )));
            }
        }
    } else {
        serde_json::Map::new()
    };

    map.insert(section.to_owned(), value);
    let bytes = serde_json::to_vec_pretty(&serde_json::Value::Object(map))
        .map_err(|e| IdentityError(format!("failed to encode config.json: {e}")))?;
    fsutil::write_private(&cfg_path, &bytes)
        .map_err(|e| IdentityError(format!("failed to write {}: {e}", cfg_path.display())))?;
    Ok(())
}

/// Never replaced by itself: with new keys, every device that knows this computer is lost.
fn damaged(file: &Path, what: &str) -> IdentityError {
    let (file, dir) = (file.display(), file.parent().unwrap_or(file).display());
    IdentityError(format!(
        "{file} is damaged: {what}. Put it back from a backup. Or delete the folder {dir}: then \
         this computer gets a new identity, and every device has to be unpaired and paired again."
    ))
}

pub fn load_or_create_with_config(
    data_dir: &Path,
    config_dir: &Path,
) -> Result<(Identity, Config), IdentityError> {
    let id_dir = data_dir.join("identity");
    fsutil::ensure_private_dir(&id_dir)
        .map_err(|e| IdentityError(format!("failed to prepare {}: {e}", id_dir.display())))?;

    let key_path = id_dir.join("key.pem");
    let cert_path = id_dir.join("cert.pem");
    let key_exists = key_path.exists();
    let cert_exists = cert_path.exists();

    let (key_pem, cert_pem) = match (key_exists, cert_exists) {
        (true, true) => {
            let read = |path: &Path| {
                fs::read_to_string(path).map_err(|e| match e.kind() {
                    ErrorKind::InvalidData => damaged(path, "it is not text"),
                    _ => IdentityError(format!("failed to read {}: {e}", path.display())),
                })
            };
            (read(&key_path)?, read(&cert_path)?)
        }
        (false, false) => {
            let (_id, key_pem, cert_pem, _spki) = generate_self_signed()?;
            fsutil::write_private(&key_path, key_pem.as_bytes()).map_err(|e| {
                IdentityError(format!("failed to write {}: {e}", key_path.display()))
            })?;
            fsutil::write_private(&cert_path, cert_pem.as_bytes()).map_err(|e| {
                IdentityError(format!("failed to write {}: {e}", cert_path.display()))
            })?;
            (key_pem, cert_pem)
        }
        (true, false) | (false, true) => {
            let missing = if key_exists { &cert_path } else { &key_path };
            return Err(damaged(missing, "it is missing"));
        }
    };

    let cert_der = parse_cert_pem(&cert_pem).map_err(|e| damaged(&cert_path, &e.0))?;
    // Not the error of the library: it can have lines of the key in it, and this goes to the log.
    let key_der =
        parse_key_pem(&key_pem).map_err(|_| damaged(&key_path, "it is not a private key"))?;
    let device_id = tls::cert_device_id(cert_der.as_ref())
        .ok_or_else(|| damaged(&cert_path, "no valid subject CN"))?;
    if !packet::is_valid_device_id(&device_id) {
        return Err(damaged(&cert_path, "its subject CN is not a device ID"));
    }
    let spki_der = tls::cert_spki_der(cert_der.as_ref());
    if spki_der.is_empty() {
        return Err(damaged(&cert_path, "no public key"));
    }
    // The connections would find out too, but without the file and a way out.
    if tls::build_server_config(cert_der.clone(), key_der.clone_key()).is_err() {
        return Err(damaged(&key_path, "it is not the ECDSA key of cert.pem"));
    }
    let config = load_or_create_config(config_dir, &device_id)?;

    Ok((
        Identity {
            device_id,
            device_name: config.name.clone(),
            device_type: DEVICE_TYPE,
            cert_der,
            key_der,
            spki_der,
        },
        config,
    ))
}

pub fn load_or_create(data_dir: &Path, config_dir: &Path) -> Result<Identity, IdentityError> {
    load_or_create_with_config(data_dir, config_dir).map(|(id, _)| id)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn create_reload_and_permissions() {
        let tmp = tempfile::Builder::new()
            .prefix("dw-id")
            .tempdir()
            .expect("tempdir");
        let data = tmp.path().join("data");
        let cfg = tmp.path().join("config");

        let id1 = load_or_create(&data, &cfg).expect("create identity");
        assert_eq!(id1.device_id.len(), 32);
        assert!(
            id1.device_id
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert_eq!(
            tls::cert_device_id(id1.cert_der.as_ref()),
            Some(id1.device_id.clone())
        );

        #[cfg(unix)]
        {
            let key_mode = fs::metadata(data.join("identity/key.pem"))
                .expect("stat key")
                .permissions()
                .mode()
                & 0o777;
            let cert_mode = fs::metadata(data.join("identity/cert.pem"))
                .expect("stat cert")
                .permissions()
                .mode()
                & 0o777;
            let dir_mode = fs::metadata(data.join("identity"))
                .expect("stat dir")
                .permissions()
                .mode()
                & 0o777;
            let cfg_mode = fs::metadata(cfg.join("config.json"))
                .expect("stat config")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(key_mode, 0o600);
            assert_eq!(cert_mode, 0o600);
            assert_eq!(dir_mode, 0o700);
            assert_eq!(cfg_mode, 0o600);
        }

        let id2 = load_or_create(&data, &cfg).expect("reload identity");
        assert_eq!(id1.device_id, id2.device_id);
        assert_eq!(id1.cert_der.as_ref(), id2.cert_der.as_ref());
        assert_eq!(id1.spki_der, id2.spki_der);
    }

    #[test]
    fn the_certificate_is_what_others_expect() {
        use x509_cert::der::Decode;

        let day = |n| SystemTime::UNIX_EPOCH + Duration::from_secs(n * DAY_SECS);
        // A clock that stands at its beginning, today, and a year with another form of the date.
        let clocks = [day(0), day(1), day(365), SystemTime::now(), day(90 * 365)];
        let mut serials = std::collections::HashSet::new();
        for now in clocks.repeat(5) {
            let (id, _, cert_pem, spki) = generate_at(now).expect("generate");
            let cert = parse_cert_pem(&cert_pem).expect("PEM");
            let read = x509_cert::Certificate::from_der(&cert).expect("a certificate");
            // Each length and number is written the only way that is allowed.
            assert_eq!(read.to_der().expect("DER"), cert.to_vec());
            let content = read.tbs_certificate();
            // This text begins with the last part.
            let name = format!("OU=KDE Connect,O=KDE,CN={id}");
            assert_eq!(content.subject().to_string(), name);
            assert_eq!(content.issuer(), content.subject());
            assert_eq!(tls::cert_spki_der(&cert), spki);
            let serial = content.serial_number().as_bytes();
            assert!(serial.len() == 20 && serial[0] < 0x80, "{serial:?}");
            assert!(serials.insert(serial.to_vec()), "the same number twice");
            // ecdsa-with-SHA384, in both places.
            for label in [read.signature_algorithm(), content.signature()] {
                assert_eq!(label.oid.to_string(), "1.2.840.10045.4.3.3");
                assert_eq!(label.parameters, None);
            }
            let validity = content.validity();
            let days = |time: Time| time.to_unix_duration().as_secs() / DAY_SECS;
            let today = now.duration_since(day(0)).expect("a date").as_secs() / DAY_SECS;
            assert_eq!(days(validity.not_before), today.saturating_sub(365));
            assert_eq!(days(validity.not_after), today + 3650);
            let signed = content.to_der().expect("DER");
            let signature = read.signature().as_bytes().expect("whole bytes");
            let point = &spki[spki.len() - 97..];
            let algorithm = &ring::signature::ECDSA_P384_SHA384_ASN1;
            ring::signature::UnparsedPublicKey::new(algorithm, point)
                .verify(&signed, signature)
                .expect("signed by its own key");
        }
    }

    #[test]
    fn a_length_is_written_in_the_shortest_way() {
        let starts: [(usize, &[u8]); 6] = [
            (0, &[TEXT, 0]),
            (127, &[TEXT, 127]),
            (128, &[TEXT, 0x81, 128]),
            (255, &[TEXT, 0x81, 255]),
            (256, &[TEXT, 0x82, 1, 0]),
            (512, &[TEXT, 0x82, 2, 0]),
        ];
        for (length, start) in starts {
            let written = der(TEXT, &[&vec![7; length]]);
            assert!(written.starts_with(start), "{length}");
            assert_eq!(written.len(), start.len() + length);
        }
    }

    /// Somebody who knows nothing of our libraries.
    #[cfg(target_os = "linux")]
    #[test]
    fn openssl_takes_the_certificate_and_its_key() {
        let dir = tempfile::tempdir().expect("a folder");
        let openssl = |args: &[&str]| {
            let mut openssl = std::process::Command::new("openssl");
            openssl.args(args).current_dir(dir.path()).output()
        };
        if std::env::var_os("CI").is_none() && openssl(&["version"]).is_err() {
            return println!("skipped (there is no openssl, and this is not CI)");
        }
        let says = |args: &[&str]| {
            let out = openssl(args).expect("openssl");
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "{args:?}: {error}");
            String::from_utf8(out.stdout).expect("text")
        };
        let (id, key, cert, _) = generate_self_signed().expect("generate");
        fs::write(dir.path().join("key"), key).expect("write");
        fs::write(dir.path().join("cert"), cert).expect("write");
        says(&["verify", "-check_ss_sig", "-CAfile", "cert", "cert"]);
        let theirs = says(&["x509", "-in", "cert", "-noout", "-pubkey"]);
        assert_eq!(says(&["pkey", "-in", "key", "-pubout"]), theirs);
        let rfc = [
            "x509", "-in", "cert", "-noout", "-subject", "-nameopt", "RFC2253",
        ];
        let name = format!("subject=OU=KDE Connect,O=KDE,CN={id}\n");
        assert_eq!(says(&rfc), name);
    }

    #[test]
    fn a_pem_text_can_be_read_again() {
        for len in [1, 2, 3, 47, 48, 49, 200] {
            let der: Vec<u8> = (0..len).map(|n| (n * 37) as u8).collect();
            let read = CertificateDer::from_pem_slice(pem("CERTIFICATE", &der).as_bytes());
            assert_eq!(read.expect("PEM").to_vec(), der);
        }
    }

    #[test]
    fn damaged_keys_name_the_file_and_stay() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (data, cfg) = (tmp.path().join("data"), tmp.path().join("config"));
        load_or_create(&data, &cfg).expect("create");
        for name in ["cert.pem", "key.pem"] {
            let path = data.join("identity").join(name);
            let good = fs::read(&path).expect("read");
            let text = String::from_utf8(good.clone()).expect("text");
            let without_a_line: Vec<_> = text.lines().take(2).chain(text.lines().skip(3)).collect();
            // In the last one, the error of the library would show the line.
            for bad in [
                b"".to_vec(),
                b"partial".to_vec(),
                b"\xff\xfe\x00".to_vec(),
                without_a_line.join("\n").into_bytes(),
                b"-----BEGIN SECRET\n".to_vec(),
            ] {
                fs::write(&path, &bad).expect("write");
                let error = load_or_create(&data, &cfg)
                    .map(|_| ())
                    .expect_err("damaged")
                    .0;
                assert!(error.contains(&*path.to_string_lossy()), "{error}");
                assert!(error.contains("paired again"), "{error}");
                // As the library writes bytes: S, E, C.
                let shows = error.contains("SECRET") || error.contains("83, 69, 67");
                assert!(name != "key.pem" || !shows, "{error}");
                assert_eq!(fs::read(&path).expect("read"), bad);
            }
            fs::write(&path, good).expect("write");
        }
        // The key of another computer.
        let path = data.join("identity/key.pem");
        let good = fs::read(&path).expect("read");
        let (_, other, _, _) = generate_self_signed().expect("another");
        fs::write(&path, other).expect("write");
        let error = load_or_create(&data, &cfg)
            .map(|_| ())
            .expect_err("damaged")
            .0;
        assert!(error.contains("not the ECDSA key of cert.pem"), "{error}");
        fs::write(&path, good).expect("write");
        load_or_create(&data, &cfg).expect("whole again");
    }

    #[test]
    fn only_one_file_is_an_error() {
        let tmp = tempfile::Builder::new()
            .prefix("dw-id-half")
            .tempdir()
            .expect("tempdir");
        let data = tmp.path().join("data");
        let cfg = tmp.path().join("config");
        let id_dir = data.join("identity");
        fs::create_dir_all(&id_dir).expect("mkdir");
        fs::write(id_dir.join("cert.pem"), "partial").expect("write cert");

        let error = || load_or_create(&data, &cfg).map(|_| ()).expect_err("half").0;
        assert!(error().contains("key.pem is damaged: it is missing"));

        fs::remove_file(id_dir.join("cert.pem")).expect("rm cert");
        fs::write(id_dir.join("key.pem"), "partial").expect("write key");
        assert!(error().contains("cert.pem is damaged: it is missing"));
    }

    #[test]
    fn an_unknown_look_is_the_one_of_the_system() {
        let tmp = tempfile::tempdir().expect("tempdir");
        for (look, expected) in [("dark", "dark"), ("pink", "system")] {
            let body = format!(r#"{{"deviceName": "Desk", "look": "{look}"}}"#);
            fs::write(tmp.path().join("config.json"), body).expect("write config");
            let config = load_or_create_config(tmp.path(), "").expect("load");
            assert_eq!(config.look, expected);
        }
    }

    #[test]
    fn a_colour_that_cannot_be_read_is_the_first_one() {
        let tmp = tempfile::tempdir().expect("tempdir");
        for (colour, name, picked) in [
            (r#"{"colour": "sky", "picked": true}"#, "sky", true),
            (r#"{"colour": "sky"}"#, "sky", false),
            (r#"{"colour": "pink", "picked": true}"#, "coral", false),
            (r#""sky""#, "coral", false),
            ("null", "coral", false),
        ] {
            let body = format!(r#"{{"deviceName": "Desk", "colour": {colour}}}"#);
            fs::write(tmp.path().join("config.json"), body).expect("write config");
            let config = load_or_create_config(tmp.path(), "a").expect("load");
            assert_eq!(config.colour, Colour { name, picked }, "{colour}");
            assert_eq!((config.name.as_str(), config.unread), ("Desk", None));
        }
    }

    #[test]
    fn invalid_config_json_warns_and_keeps_file() {
        let tmp = tempfile::Builder::new()
            .prefix("dw-cfg-bad")
            .tempdir()
            .expect("tempdir");
        let data = tmp.path().join("data");
        let cfg = tmp.path().join("config");
        fs::create_dir_all(&cfg).expect("mkdir");
        fs::write(cfg.join("config.json"), "{not json").expect("write bad cfg");

        let (id, config) = load_or_create_with_config(&data, &cfg).expect("load with bad config");
        assert!(!id.device_name.is_empty());
        assert_eq!(config.unread, Some(cfg.join("config.json")));
        assert_eq!(
            fs::read_to_string(cfg.join("config.json")).expect("read"),
            "{not json"
        );
    }

    #[test]
    fn settings_that_are_not_utf_8_stay_as_they_are() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (file, body) = (tmp.path().join("config.json"), b"{\"look\": \"dark\xff\"}");
        fs::write(&file, body).expect("write config");
        let unread = load_or_create_config(tmp.path(), "").expect("load").unread;
        assert_eq!(unread.as_ref(), Some(&file));

        // The file was good at the start.
        let error = save_section(tmp.path(), &Config::default(), "look").expect_err("no text");
        let expected = "stream did not contain valid UTF-8";
        let expected = format!("failed to read {}: {expected}", file.display());
        assert_eq!(error.0, expected);
        assert_eq!(fs::read(&file).expect("read"), body);
    }

    /// A pause lasts until somebody ends it, also if the file has a mistake.
    #[test]
    fn a_mistake_in_the_file_does_not_end_a_pause() {
        let tmp = tempfile::tempdir().expect("tempdir");
        for (body, expected) in [
            (r#"{"paused": true, "look": "dark",}"#, true),
            ("{\"paused\" :\n\ttrue, \"look\": \"dark\",}", true),
            (r#"{"paused": "yes"}"#, true),
            (r#"{"paused": false, "look": "dark",}"#, false),
            ("{\"paused\" :\n\tfalse, \"look\": \"dark\",}", false),
            (r#"{"look": "dark",}"#, false),
        ] {
            fs::write(tmp.path().join("config.json"), body).expect("write config");
            let config = load_or_create_config(tmp.path(), "").expect("load");
            assert_eq!(config.paused, expected, "{body}");
        }
    }

    // An install from before the switch existed must still find other computers.
    #[test]
    fn mdns_is_on_without_a_setting() {
        let tmp = tempfile::tempdir().expect("tempdir");
        fs::write(tmp.path().join("config.json"), r#"{"deviceName":"Desk"}"#).expect("write");
        let (_, loaded) =
            load_or_create_with_config(&tmp.path().join("data"), tmp.path()).expect("load");
        assert!(loaded.mdns);
    }

    #[test]
    fn clipboard_config_preserves_unknown_fields_and_mode_0600() {
        let tmp = tempfile::Builder::new()
            .prefix("dw-cfg-clip")
            .tempdir()
            .expect("tempdir");
        let data = tmp.path().join("data");
        let cfg = tmp.path().join("config");
        fs::create_dir_all(&cfg).expect("mkdir");
        fs::write(
            cfg.join("config.json"),
            r#"{"deviceName":"Desk","mdns":false,"customKey":{"nested":42}}"#,
        )
        .expect("write cfg");

        let (_, loaded) = load_or_create_with_config(&data, &cfg).expect("load");
        assert!(!loaded.mdns);
        assert!(!loaded.clipboard.sync());
        assert!(!loaded.clipboard.send_concealed);
        assert!(!loaded.clipboard.images());
        assert_eq!(loaded.clipboard.max_image_mb, 10);

        let config = Config {
            clipboard: ClipboardConfig {
                receive: true,
                send: true,
                images_receive: true,
                images_send: true,
                send_concealed: true,
                max_image_mb: 20,
            },
            ..Config::default()
        };
        save_section(&cfg, &config, "clipboard").expect("save clipboard");

        #[cfg(unix)]
        let mode = fs::metadata(cfg.join("config.json"))
            .expect("stat")
            .permissions()
            .mode()
            & 0o777;
        #[cfg(unix)]
        assert_eq!(mode, 0o600);

        let raw: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(cfg.join("config.json")).expect("read"))
                .expect("json");
        assert_eq!(raw["deviceName"], "Desk");
        assert_eq!(raw["mdns"], false);
        assert_eq!(raw["customKey"]["nested"], 42);
        assert_eq!(raw["clipboard"]["sync"], true);
        assert_eq!(raw["clipboard"]["sendConcealed"], true);
        assert_eq!(raw["clipboard"]["images"], true);
        assert_eq!(raw["clipboard"]["maxImageMB"], 20);

        let (_, reloaded) = load_or_create_with_config(&data, &cfg).expect("reload");
        assert!(reloaded.clipboard.sync());
        assert!(reloaded.clipboard.send_concealed);
        assert!(reloaded.clipboard.images());
        assert_eq!(reloaded.clipboard.max_image_mb, 20);
    }
}
