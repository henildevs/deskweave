// SPDX-License-Identifier: GPL-3.0-only

use std::fs;
use std::io;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

#[cfg(feature = "screen")]
use crate::json::json;
use log::warn;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::colour::{self, Colour};
use crate::few::FewMap;
use crate::saving::{self, Saving, Turn};
use crate::{features, fsutil, identity, packet, tls};

/// Whoever has it could take pictures of this screen without a question, so it is in no log.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Token(pub String);

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a token")
    }
}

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
    /// It told so, together with its colour. An older version does not.
    pub is_mac: Option<bool>,
    /// Whether its keys change places is its own choice. Not in a record of an older version: there one switch counted for
    /// all, see `take_over_switches`.
    pub own_keys: bool,
    /// When it was last connected, in seconds.
    pub last_seen: Option<i64>,
    /// Nobody here has chosen where it stands, or both said the same last. So its place follows what it tells. Not
    /// in a record of an older version: there somebody may have chosen.
    pub follows: bool,
    /// It sees this screen without a question. Only beside the right [`features::SCREEN_LOOK`], and only from the answer
    /// "Always" to a question. The text is what the desktop gave, so that it does not ask either, or empty.
    pub always_sees: Option<Token>,
    /// When it last began to see this screen, in seconds. Only from a look that has begun to send. For the people here: it
    /// goes to no other computer.
    pub last_look: Option<i64>,
    /// How long that look took, in seconds. `None`: it is not over, or nobody saw its end, such as after a crash. A build without
    /// `screen` keeps only the start.
    #[cfg(feature = "screen")]
    pub last_look_for: Option<u32>,
    /// The name that stood in the sign of that look.
    #[cfg(feature = "screen")]
    pub last_look_name: Option<String>,
    /// All looks that are known, the last one too.
    #[cfg(feature = "screen")]
    pub looks: Looks,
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
    #[serde(rename = "mac", skip_serializing_if = "Option::is_none")]
    is_mac: Option<bool>,
    #[serde(rename = "ownKeys")]
    own_keys: bool,
    #[serde(rename = "lastSeen", skip_serializing_if = "Option::is_none")]
    last_seen: Option<i64>,
    #[serde(rename = "placeFollows")]
    follows: bool,
    #[serde(rename = "alwaysSees", skip_serializing_if = "Option::is_none")]
    always_sees: Option<&'a str>,
    #[serde(rename = "lastLook", skip_serializing_if = "Option::is_none")]
    last_look: Option<i64>,
    #[cfg(feature = "screen")]
    #[serde(rename = "lastLookFor", skip_serializing_if = "Option::is_none")]
    last_look_for: Option<u32>,
    #[cfg(feature = "screen")]
    #[serde(rename = "lastLookName", skip_serializing_if = "Option::is_none")]
    last_look_name: Option<&'a str>,
    #[cfg(feature = "screen")]
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    looks: &'a [(i64, u32)],
}

/// For each day on which it looked: when the first look began, in seconds, and how many there were. The day that was counted
/// last is the last one. The days are those of UTC: the service needs no calendar for them.
#[cfg(feature = "screen")]
pub type Looks = Vec<(i64, u32)>;

/// So many days are kept. Only a look on one more day takes the oldest away, however many looks there are on a day.
#[cfg(feature = "screen")]
const DAYS: usize = 31;

#[cfg(feature = "screen")]
fn place_of(looks: &Looks, at: i64) -> Option<usize> {
    let day = |at: i64| at.div_euclid(86_400);
    looks.iter().position(|(first, _)| day(*first) == day(at))
}

#[cfg(feature = "screen")]
fn count(looks: &mut Looks, at: i64, many: u32) {
    let (mut first, mut all) = (at, many);
    // A clock that was set to and fro comes back to a day that is not the last one.
    if let Some(place) = place_of(looks, at) {
        let before = looks.remove(place);
        (first, all) = (at.min(before.0), many.saturating_add(before.1));
    } else if looks.len() == DAYS {
        looks.remove(0);
    }
    looks.push((first, all));
}

/// `last`: when the last look began. An older version has written only that one.
#[cfg(feature = "screen")]
fn read_looks(value: &Value, last: Option<i64>) -> Looks {
    let mut looks = Looks::new();
    for it in value.as_array().into_iter().flatten() {
        if let (Some(at), Some(many @ 1..)) = (seconds(&it[0]), seconds(&it[1])) {
            count(&mut looks, at.into(), many);
        }
    }
    if let Some(last) = last.filter(|last| place_of(&looks, *last).is_none()) {
        count(&mut looks, last, 1);
    }
    looks
}

/// How the name of such a note ends. The other files here are the pairs.
#[cfg(feature = "screen")]
const GONE: &str = "gone";

/// It had looked at this screen, and ended the pair itself. It stays until somebody here has read it.
#[cfg(feature = "screen")]
#[derive(Debug, Clone, PartialEq)]
struct Gone {
    name: String,
    at: i64,
    seconds: Option<u32>,
    looks: Looks,
}

#[cfg(feature = "screen")]
impl Gone {
    /// `None`: that is no such note.
    fn read(path: &Path) -> Option<(String, Self)> {
        let id = path.file_stem()?.to_str()?;
        let note: Value = serde_json::from_slice(fs::read_to_string(path).ok()?.as_bytes()).ok()?;
        let at = i64::try_from(note["lastLook"].as_u64()?).ok()?;
        let gone = Self {
            name: note["name"].as_str()?.to_owned(),
            at,
            seconds: seconds(&note["lastLookFor"]),
            looks: read_looks(&note["looks"], Some(at)),
        };
        packet::is_valid_device_id(id).then(|| (id.to_owned(), gone))
    }

    fn bytes(&self, id: &str) -> io::Result<Vec<u8>> {
        Ok(serde_json::to_vec(&self.json(id))?)
    }

    fn json(&self, id: &str) -> Value {
        json!({ "id": id, "name": self.name, "lastLook": self.at, "lastLookFor": self.seconds, "looks": self.looks })
    }
}

#[cfg(feature = "screen")]
fn seconds(value: &Value) -> Option<u32> {
    value.as_u64().and_then(|n| u32::try_from(n).ok())
}

pub struct TrustStore {
    dir: PathBuf,
    devices: FewMap<String, TrustedDevice>,
    /// What each may use as soon as it is saved, and not before.
    asked: FewMap<String, Vec<String>>,
    #[cfg(feature = "screen")]
    gone: FewMap<String, Gone>,
    /// The last one that ended the pair itself: its first picture may be heard of only after that.
    #[cfg(feature = "screen")]
    ended: Option<String>,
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

        let mut devices = FewMap::default();
        #[cfg(feature = "screen")]
        let mut gone = FewMap::default();
        for entry in fs::read_dir(&dir)? {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    warn!("failed to read trust directory entry: {e}");
                    continue;
                }
            };
            let path = entry.path();
            #[cfg(feature = "screen")]
            if path.extension().is_some_and(|end| end == GONE) {
                match Gone::read(&path) {
                    Some((id, note)) => _ = gone.insert(id, note),
                    None => warn!("{} is no note; skipping", path.display()),
                }
                continue;
            }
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
            let rec: Value = match serde_json::from_slice(contents.as_bytes()) {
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
            // What cannot be a time is none.
            let last_look = (rec["lastLook"].as_u64())
                .and_then(|at| u32::try_from(at).ok())
                .map(i64::from);
            let device = TrustedDevice {
                device_name: packet::sanitize_name(&device_name),
                device_type,
                protocol_version,
                cert_der: cert_der.as_ref().to_vec(),
                cert_pem,
                paired_at,
                last_address: rec["lastAddress"].as_str().and_then(|a| a.parse().ok()),
                // What is not a list allows nothing.
                allow: rec.get("allow").map(ids).map(features::renamed),
                label: (rec["label"].as_str())
                    .map(packet::sanitize_name)
                    .filter(|label| !label.is_empty()),
                colour: colour::named(&rec["colour"]),
                own_colour: rec["ownColour"].as_object().and_then(Colour::read),
                is_mac: rec["mac"].as_bool(),
                own_keys: rec["ownKeys"] == true,
                last_seen: rec["lastSeen"].as_i64(),
                follows: rec["placeFollows"] == true,
                always_sees: (rec["alwaysSees"].as_str()).map(|token| Token(token.to_owned())),
                last_look,
                #[cfg(feature = "screen")]
                last_look_for: seconds(&rec["lastLookFor"]),
                #[cfg(feature = "screen")]
                last_look_name: rec["lastLookName"].as_str().map(str::to_owned),
                #[cfg(feature = "screen")]
                looks: read_looks(&rec["looks"], last_look),
                device_id: device_id.clone(),
            };
            devices.insert(device_id, device);
        }

        Ok(Self {
            dir,
            devices,
            asked: FewMap::default(),
            #[cfg(feature = "screen")]
            gone,
            #[cfg(feature = "screen")]
            ended: None,
            loaded_at: packet::now_secs(),
        })
    }

    pub fn get(&self, device_id: &str) -> Option<&TrustedDevice> {
        self.devices.get(device_id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &TrustedDevice> {
        self.devices.values()
    }

    /// Writes that a device may use these, too. It may not before [`Self::answer`]: what cannot be saved is not promised.
    /// `None`: it is not paired.
    pub fn ask(&mut self, device_id: &str, ids: &[&str]) -> Option<Saving> {
        let device = self.devices.get(device_id)?;
        // One can be in it twice, if two have asked: each of them has its own answer.
        let mut asked = self.asked.remove(device_id).unwrap_or_default();
        asked.extend(ids.iter().map(|id| (*id).to_owned()));
        self.asked.insert(device_id.to_owned(), asked);
        Some(self.write(device))
    }

    /// The end of [`Self::ask`]. What was taken away meanwhile stays away.
    pub fn answer(&mut self, device_id: &str, ids: &[&str], is_saved: bool) {
        let Some(asked) = self.asked.get_mut(device_id) else {
            return;
        };
        let at = |asked: &[String], id| asked.iter().position(|asked| asked == id);
        let now = ids
            .iter()
            .filter_map(|id| Some(asked.remove(at(asked, id)?)));
        let now: Vec<String> = now.collect();
        if asked.is_empty() {
            self.asked.remove(device_id);
        }
        let Some(device) = self.devices.get_mut(device_id) else {
            return;
        };
        if is_saved {
            let allow = device.allow.get_or_insert_default();
            allow.retain(|id| !now.contains(id));
            allow.extend(now);
        } else if let Some(device) = self.devices.get(device_id) {
            // Another save may have written it after all.
            drop(self.write(device));
        }
    }

    /// Takes features away from a device, at once and also if that cannot be saved: then it has them again after a restart.
    /// `None`: it is not paired.
    pub fn deny(&mut self, device_id: &str, ids: &[&str]) -> Option<Saving> {
        let device = self.devices.get_mut(device_id)?;
        let stays = |id: &String| !ids.contains(&id.as_str());
        device.allow.get_or_insert_default().retain(stays);
        // Who allows it again is asked again.
        device
            .always_sees
            .take_if(|_| ids.contains(&features::SCREEN_LOOK));
        if let Some(asked) = self.asked.get_mut(device_id) {
            asked.retain(stays);
        }
        let device = self.devices.get(device_id)?;
        Some(self.write(device))
    }

    /// Whether this device sees the screen here without a question. `None`: that is so already, or it is not paired.
    #[cfg(feature = "screen")]
    pub fn set_always(&mut self, device_id: &str, on: bool) -> Option<Saving> {
        let device = self.devices.get_mut(device_id)?;
        if device.always_sees.is_some() == on {
            return None;
        }
        device.always_sees = on.then(Token::default);
        let device = self.devices.get(device_id)?;
        Some(self.write(device))
    }

    /// What the desktop gave for the next time. It lives as long as "always".
    #[cfg(feature = "screen")]
    pub fn set_token(&mut self, device_id: &str, token: String) {
        let device = self.devices.get_mut(device_id);
        let old = device.and_then(|device| device.always_sees.as_mut());
        let Some(old) = old.filter(|old| old.0 != token) else {
            return;
        };
        old.0 = token;
        if let Some(device) = self.devices.get(device_id) {
            drop(self.note(device));
        }
    }

    /// While everything is off, or the administrator has locked it: then somebody has to answer again after that.
    #[cfg(feature = "screen")]
    pub fn forget_always(&mut self) -> Vec<Saving> {
        let devices = self.devices.values_mut();
        let had = devices.filter_map(|d| d.always_sees.take().map(|_| d.device_id.clone()));
        let had: Vec<String> = had.collect();
        let had = had.iter().filter_map(|id| self.devices.get(id));
        had.map(|device| self.note(device)).collect()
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
        for device in self.devices.values().filter(is_new) {
            drop(self.note(device));
        }
    }

    /// The look that began then has shown something, or is over after so many seconds. Of several in one second, or with a
    /// clock that was set back, the longest counts. Only a look that has shown something may tell its end. `name` stood in its sign.
    #[cfg(feature = "screen")]
    pub fn looked(&mut self, device_id: &str, at: i64, name: Option<&str>, seconds: Option<u32>) {
        // The other computer ended the pair while it looked.
        let gone = self.gone.get_mut(device_id);
        if let Some(gone) = gone.filter(|gone| gone.at == at && gone.seconds < seconds) {
            gone.seconds = seconds;
            let bytes = gone.bytes(device_id);
            drop(self.note_at(self.gone_path(device_id), bytes));
        }
        let Some(device) = self.devices.get_mut(device_id) else {
            if seconds.is_none() && self.ended.take_if(|id| id == device_id).is_some() {
                let name = name.unwrap_or(device_id).to_owned();
                let looks = vec![(at, 1)];
                let gone = Gone {
                    name,
                    at,
                    seconds,
                    looks,
                };
                self.leave_note(device_id, gone);
            }
            return;
        };
        let is_it = device.last_look == Some(at);
        match seconds {
            Some(_) if is_it && device.last_look_for < seconds => device.last_look_for = seconds,
            None if !is_it || device.last_look_name.as_deref() != name => {
                // One under another name in the same second: the one before was over within it.
                (device.last_look, device.last_look_for) = (Some(at), None);
                device.last_look_name = name.map(str::to_owned);
                count(&mut device.looks, at, 1);
            }
            _ => return,
        }
        if let Some(device) = self.devices.get(device_id) {
            drop(self.note(device));
        }
    }

    /// Writes what nobody here has done to this device. A file that somebody took away to end the trust must not come back for that.
    fn note(&self, device: &TrustedDevice) -> Saving {
        self.note_at(self.device_path(&device.device_id), self.encoded(device))
    }

    fn note_at(&self, path: PathBuf, bytes: io::Result<Vec<u8>>) -> Saving {
        // This takes the place of what somebody here did and still waits for the disk, such as a new pair.
        let is_theirs = saving::waits(&path) == Some(Turn::First);
        saving::save(&path.clone(), Turn::Later, move || {
            // Who cannot look into the folder does not know whether it is there.
            path.parent().map_or(Ok(()), fsutil::ensure_private_dir)?;
            if is_theirs || path.try_exists()? {
                fsutil::write_private(&path, &bytes?)?;
            }
            Ok(())
        })
    }

    /// Counts at once, and until the next start also if it cannot be saved.
    pub fn keep(&mut self, dev: TrustedDevice) -> Saving {
        let saving = self.write(&dev);
        #[cfg(feature = "screen")]
        self.ended.take_if(|id| *id == dev.device_id);
        self.devices.insert(dev.device_id.clone(), dev);
        saving
    }

    /// What a paired device tells of itself. It counts at once.
    pub fn remember(&mut self, dev: TrustedDevice) {
        drop(self.note(&dev));
        self.devices.insert(dev.device_id.clone(), dev);
    }

    /// Writes what somebody here has done. Every write has all that is known, so the newest one can stand for those before
    /// it.
    fn write(&self, dev: &TrustedDevice) -> Saving {
        let path = self.device_path(&dev.device_id);
        let bytes = self.encoded(dev);
        saving::save(&path.clone(), Turn::First, move || {
            fsutil::write_private(&path, &bytes?)
        })
    }

    fn encoded(&self, dev: &TrustedDevice) -> io::Result<Vec<u8>> {
        // Always there, so that the old switches count only once.
        let mut allow = dev.allow.clone().unwrap_or_default();
        let asked = self.asked.get(&dev.device_id).into_iter().flatten();
        for id in asked {
            if !allow.contains(id) {
                allow.push(id.clone());
            }
        }
        let rec = TrustRecord {
            device_id: &dev.device_id,
            device_name: &dev.device_name,
            device_type: &dev.device_type,
            protocol_version: dev.protocol_version,
            certificate: &dev.cert_pem,
            paired_at: dev.paired_at,
            last_address: dev.last_address.map(|a| a.to_string()),
            allow: &allow,
            label: dev.label.as_deref(),
            colour: dev.colour,
            own_colour: dev.own_colour.map(Colour::json),
            is_mac: dev.is_mac,
            own_keys: dev.own_keys,
            last_seen: dev.last_seen,
            follows: dev.follows,
            always_sees: dev.always_sees.as_ref().map(|token| &*token.0),
            last_look: dev.last_look,
            #[cfg(feature = "screen")]
            last_look_for: dev.last_look_for,
            #[cfg(feature = "screen")]
            last_look_name: dev.last_look_name.as_deref(),
            #[cfg(feature = "screen")]
            looks: &dev.looks,
        };
        serde_json::to_vec_pretty(&rec).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Ends the trust at once, and also if the file stays: then it is back after a restart. What still waited to be written
    /// about this device is not written any more.
    pub fn remove(&mut self, device_id: &str) -> Saving {
        self.devices.remove(device_id);
        self.asked.remove(device_id);
        delete(self.device_path(device_id))
    }

    /// Before [`Self::remove`], if the other computer ends the pair. Whoever never looked leaves nothing.
    #[cfg(feature = "screen")]
    pub fn ended_there(&mut self, device_id: &str) {
        let Some(device) = self.devices.get(device_id) else {
            return;
        };
        self.ended = Some(device_id.to_owned());
        let Some(at) = device.last_look else {
            return;
        };
        let gone = Gone {
            name: (device.label.as_ref().or(device.last_look_name.as_ref()))
                .unwrap_or(&device.device_name)
                .clone(),
            at,
            seconds: device.last_look_for,
            looks: device.looks.clone(),
        };
        self.leave_note(device_id, gone);
    }

    /// The looks of a note that nobody has read yet count in the new one, too.
    #[cfg(feature = "screen")]
    fn leave_note(&mut self, device_id: &str, mut gone: Gone) {
        if let Some(before) = self.gone.remove(device_id) {
            let looks = std::mem::replace(&mut gone.looks, before.looks);
            // With the same last look it is the same pair: the service ended after the note, and before the pair was gone.
            for (at, many) in looks.into_iter().filter(|_| before.at != gone.at) {
                count(&mut gone.looks, at, many);
            }
        }
        let (path, bytes) = (self.gone_path(device_id), gone.bytes(device_id));
        self.gone.insert(device_id.to_owned(), gone);
        drop(saving::save(&path.clone(), Turn::First, move || {
            fsutil::write_private(&path, &bytes?)
        }));
    }

    #[cfg(feature = "screen")]
    pub fn gone_json(&self) -> Vec<Value> {
        self.gone.iter().map(|(id, gone)| gone.json(id)).collect()
    }

    /// Somebody has read the note about the look that began then. `None`: there is no such note any more.
    #[cfg(feature = "screen")]
    pub fn has_read(&mut self, device_id: &str, at: i64) -> Option<Saving> {
        self.gone.get(device_id).filter(|gone| gone.at == at)?;
        self.gone.remove(device_id);
        Some(delete(self.gone_path(device_id)))
    }

    #[cfg(feature = "screen")]
    fn gone_path(&self, device_id: &str) -> PathBuf {
        self.dir.join(format!("{device_id}.{GONE}"))
    }

    fn device_path(&self, device_id: &str) -> PathBuf {
        self.dir.join(format!("{device_id}.json"))
    }
}

fn delete(path: PathBuf) -> Saving {
    saving::save(&path.clone(), Turn::First, move || {
        match fs::remove_file(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            removed => removed,
        }
    })
}

pub fn der_to_cert_pem(der: &[u8]) -> String {
    identity::pem("CERTIFICATE", der)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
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
            allow: Some(features::renamed(
                allow.iter().map(|id| (*id).to_owned()).collect(),
            )),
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
            #[cfg(feature = "screen")]
            looks: Looks::new(),
        }
    }

    impl TrustStore {
        /// As `allow` and `deny` do it.
        pub(crate) fn set_allowed(&mut self, id: &str, ids: &[&str], on: bool) -> io::Result<()> {
            let saving = if on {
                self.ask(id, ids)
            } else {
                self.deny(id, ids)
            };
            let saved = saving.expect("paired").wait();
            if on {
                self.answer(id, ids, saved.is_ok());
            }
            saved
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
            .keep(TrustedDevice {
                device_id: id.clone(),
                device_name: "Phone".to_owned(),
                device_type: "phone".to_owned(),
                protocol_version: 8,
                cert_der: cert_der.as_ref().to_vec(),
                cert_pem: cert_pem.clone(),
                paired_at: 1797865371,
                last_address: Some(Ipv4Addr::new(10, 0, 0, 7)),
                allow: Some(vec![
                    "clipboard-send".to_owned(),
                    "of-the-future".to_owned(),
                ]),
                label: Some("Mine".to_owned()),
                colour: Some("plum"),
                own_colour: Colour::read(
                    &serde_json::from_str(r#"{"colour": "sky", "picked": true}"#).unwrap(),
                ),
                is_mac: Some(true),
                own_keys: true,
                last_seen: Some(1797865999),
                follows: true,
                always_sees: Some(Token("x_y".to_owned())),
                last_look: Some(1797866001),
                #[cfg(feature = "screen")]
                last_look_for: Some(840),
                #[cfg(feature = "screen")]
                last_look_name: Some("Laptop".to_owned()),
                #[cfg(feature = "screen")]
                looks: vec![(1797866001, 2)],
            })
            .wait()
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
        assert_eq!(dev.is_mac, Some(true));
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
        assert_eq!(dev.always_sees, Some(Token("x_y".to_owned())));
        assert!(!format!("{dev:?}").contains("x_y"), "it is in no log");
        // Also in a build that has no screen.
        assert_eq!(dev.last_look, Some(1797866001));
        #[cfg(feature = "screen")]
        assert_eq!(
            (dev.last_look_for, &*dev.looks),
            (Some(840), &[(1797866001, 2)][..])
        );

        let saved = fs::read_to_string(&file_path).expect("read");
        let again = reloaded.encoded(dev).expect("JSON");
        assert_eq!(String::from_utf8(again), Ok(saved.clone()));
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
            ("lastLook", serde_json::json!("today")),
            ("lastLook", serde_json::json!(-1)),
            ("lastLook", serde_json::json!(1.5)),
            ("lastLook", serde_json::json!(1_u64 << 60)),
            #[cfg(feature = "screen")]
            ("lastLookFor", serde_json::json!(-1)),
            #[cfg(feature = "screen")]
            ("lastLookFor", serde_json::json!("long")),
            #[cfg(feature = "screen")]
            ("lastLookFor", serde_json::json!(1_u64 << 60)),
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
                dev.last_look.is_some(),
                #[cfg(feature = "screen")]
                dev.last_look_for.is_some(),
            ];
            let names = [
                "label",
                "colour",
                "ownColour",
                "lastSeen",
                "lastLook",
                #[cfg(feature = "screen")]
                "lastLookFor",
            ];
            let expected = names.map(|name| name != field);
            assert_eq!(left, expected, "{field}");
        }

        // A choice that cannot be read is lost, and the pairing is not.
        let choice = |store: &TrustStore| store.get(&id).expect("still paired").allow.clone();
        let both = ["clipboard-send", "of-the-future"];
        let both: Vec<_> = both.map(str::to_owned).into();
        assert_eq!(choice(&reloaded), Some(both));
        let mut file: Value = serde_json::from_str(&saved).expect("JSON");
        for (allow, read) in [
            (serde_json::json!("clipboard"), &[][..]),
            (serde_json::json!(null), &[]),
            (serde_json::json!({ "clipboard": true }), &[]),
            (serde_json::json!([]), &[]),
            (serde_json::json!([1, "files-send", null]), &["files-send"]),
            // Of an older version, in which these two were for both ways.
            (
                serde_json::json!(["clipboard", "x", "clipboard-images"]),
                &[
                    "clipboard-receive",
                    "clipboard-send",
                    "x",
                    "clipboard-images-receive",
                    "clipboard-images-send",
                ],
            ),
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
        store.remove(&id).wait().expect("remove");
        assert!(!file_path.exists());
        assert!(store.get(&id).is_none());
    }

    #[test]
    fn allowing_needs_the_disk_and_denying_does_not() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (id, _, cert_pem, _) = identity::generate_self_signed().expect("gen");
        let mut store = TrustStore::load(tmp.path()).expect("load");
        assert!(store.ask(&id, &["a"]).is_none(), "not paired");
        let mut dev = device(&id, &[]);
        (dev.cert_pem, dev.allow) = (cert_pem, None);
        store.keep(dev).wait().expect("save");
        let choice = |store: &TrustStore| store.get(&id).and_then(|d| d.allow.clone());
        let list = |ids: &[&str]| Some(ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>());
        let reload = || choice(&TrustStore::load(tmp.path()).expect("reload"));
        assert_eq!(reload(), list(&[]), "always written");

        let two = ["a", "b"].map(|one| store.ask(&id, &[one]).expect("paired"));
        for saving in two {
            saving.wait().expect("saved");
        }
        assert_eq!(
            reload(),
            list(&["a", "b"]),
            "the second does not lose the first"
        );
        ["a", "b"]
            .iter()
            .for_each(|one| store.answer(&id, &[one], true));
        assert_eq!(choice(&store), list(&["a", "b"]));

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

    /// The disk is slow, and the user is not.
    #[test]
    fn what_was_taken_away_meanwhile_does_not_come() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (id, _, cert_pem, _) = identity::generate_self_signed().expect("gen");
        let mut store = TrustStore::load(tmp.path()).expect("load");
        let mut dev = device(&id, &[]);
        dev.cert_pem = cert_pem;
        drop(store.keep(dev.clone()));
        let choice = |store: &TrustStore| store.get(&id).and_then(|d| d.allow.clone());
        let reload = || TrustStore::load(tmp.path()).expect("reload");

        let asked = store.ask(&id, &["a", "b"]).expect("paired");
        assert_eq!(choice(&store), Some(vec![]), "not saved yet");
        // Another save in between has them, too.
        store.remember(store.get(&id).expect("paired").clone());
        let denied = store.deny(&id, &["a"]).expect("paired");
        asked.wait().expect("saved");
        store.answer(&id, &["a", "b"], true);
        denied.wait().expect("saved");
        let b = Some(vec!["b".to_owned()]);
        assert_eq!((choice(&store), choice(&reload())), (b.clone(), b));

        // Two ask for the same at once, and only one of them may.
        for first in [true, false] {
            let asked = [(); 2].map(|()| store.ask(&id, &["b", "c"]).expect("paired"));
            for asked in asked {
                asked.wait().expect("saved");
            }
            store.answer(&id, &["b", "c"], first);
            store.answer(&id, &["b", "c"], !first);
            saving::all_until(Turn::Later).wait().expect("all");
            let both = Some(vec!["b".to_owned(), "c".to_owned()]);
            assert_eq!((choice(&store), choice(&reload())), (both.clone(), both));
            store
                .deny(&id, &["c"])
                .expect("paired")
                .wait()
                .expect("saved");
        }

        // What waits does not bring it back.
        store.seen(&id);
        store.remember(store.get(&id).expect("paired").clone());
        let asked = store.ask(&id, &["a"]).expect("paired");
        let removed = store.remove(&id);
        store.save_seen();
        asked.wait().expect("the newest one counts");
        store.answer(&id, &["a"], true);
        removed.wait().expect("removed");
        saving::all_until(Turn::Later).wait().expect("all");
        assert!(store.get(&id).is_none() && reload().get(&id).is_none());

        // Nor does what was asked for the old pairing come with a new one.
        drop(store.keep(dev.clone()));
        let asked = store.ask(&id, &["a"]).expect("paired");
        drop(store.remove(&id));
        store.keep(dev.clone()).wait().expect("saved");
        asked.wait().expect("the newest one counts");
        store.answer(&id, &["a"], true);
        let none = Some(vec![]);
        assert_eq!((choice(&store), choice(&reload())), (none.clone(), none));

        // A new pairing right before the end.
        drop(store.keep(dev));
        store.seen(&id);
        store.save_seen();
        saving::all_until(Turn::Later).wait().expect("all");
        let saved = reload();
        assert!(saved.get(&id).expect("paired").last_seen.is_some());
    }

    /// "Always" and what the desktop gave for it are there after the next start.
    #[cfg(feature = "screen")]
    #[test]
    fn always_and_its_token_last() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (id, _, cert_pem, _) = identity::generate_self_signed().expect("gen");
        let mut store = TrustStore::load(tmp.path()).expect("load");
        let mut laptop = device(&id, &[]);
        laptop.cert_pem = cert_pem;
        store.keep(laptop).wait().expect("save");
        let saved = || {
            let store = TrustStore::load(tmp.path()).expect("load");
            let device = store.get(&id).expect("paired");
            device.always_sees.as_ref().map(|token| token.0.clone())
        };
        assert_eq!(saved(), None);
        let saving = store.set_always(&id, true).expect("it is new");
        saving.wait().expect("save");
        assert_eq!(
            saved().as_deref(),
            Some(""),
            "without a token of the desktop"
        );
        for token in ["abc", ""] {
            store.set_token(&id, token.to_owned());
            saving::all_until(Turn::Later).wait().expect("all");
            assert_eq!(saved().as_deref(), Some(token));
        }
        let saving = store.set_always(&id, false).expect("it is new");
        saving.wait().expect("save");
        assert_eq!(saved(), None);
    }

    /// Whatever comes from another computer or from the desktop, and what is turned off for all at once.
    #[test]
    fn a_file_that_was_taken_away_stays_away() {
        type Change = fn(&mut TrustStore, &str);
        let rename: Change = |store, id| {
            let mut device = store.get(id).expect("paired").clone();
            device.device_name.push('x');
            store.remember(device);
        };
        let changes = [
            rename,
            #[cfg(feature = "screen")]
            |store, id| {
                let token = &store.get(id).expect("paired").always_sees;
                let token = format!("{}x", token.as_ref().expect("always").0);
                store.set_token(id, token);
            },
            #[cfg(feature = "screen")]
            |store, id| {
                let device = store.devices.get_mut(id).expect("paired");
                device.always_sees = Some(Token::default());
                assert_eq!(store.forget_always().len(), 1, "somebody waits for it");
                assert_eq!(store.get(id).expect("paired").always_sees, None);
            },
        ];
        for change in changes {
            for is_slow in [false, true] {
                let tmp = tempfile::tempdir().expect("tempdir");
                let (id, _, cert_pem, _) = identity::generate_self_signed().expect("gen");
                let mut store = TrustStore::load(tmp.path()).expect("load");
                let file = tmp.path().join("trusted").join(format!("{id}.json"));
                let slow = || is_slow.then(|| saving::slow(&tmp.path().join("slow")));
                let ends = |disk: Option<saving::Slow>| {
                    drop(disk);
                    saving::all_until(Turn::Later).wait().expect("all");
                };
                let is_saved = |store: &TrustStore| {
                    let saved = fs::read(&file).expect("read");
                    saved
                        == store
                            .encoded(store.get(&id).expect("paired"))
                            .expect("JSON")
                };
                let mut laptop = device(&id, &[]);
                laptop.cert_pem = cert_pem;
                laptop.always_sees = Some(Token::default());

                // A new pair, and right after that the change.
                let disk = slow();
                drop(store.keep(laptop.clone()));
                change(&mut store, &id);
                ends(disk);
                assert!(is_saved(&store), "slow: {is_slow}");

                let disk = slow();
                change(&mut store, &id);
                change(&mut store, &id);
                ends(disk);
                assert!(is_saved(&store), "slow: {is_slow}");

                // Taken away before the change, and with a slow disk also between two.
                let disk = slow();
                if is_slow {
                    change(&mut store, &id);
                }
                fs::remove_file(&file).expect("remove");
                change(&mut store, &id);
                ends(disk);
                assert!(!file.exists(), "slow: {is_slow}");

                // Somebody here gives it a right.
                let disk = slow();
                let asked = store.ask(&id, &["a"]).expect("paired");
                change(&mut store, &id);
                ends(disk);
                asked.wait().expect("saved");
                assert!(is_saved(&store), "slow: {is_slow}");

                // Nobody can look into the folder. Then it is repaired, or nobody says that it is saved.
                #[cfg(unix)]
                {
                    let folder = tmp.path().join("trusted");
                    fs::set_permissions(&folder, fs::Permissions::from_mode(0o600)).expect("mode");
                    change(&mut store, &id);
                    ends(None);
                    assert!(is_saved(&store), "slow: {is_slow}");
                    fs::remove_dir_all(&folder).expect("remove");
                    fs::write(&folder, "").expect("a file in its place");
                    let saving = store.note(store.get(&id).expect("paired"));
                    assert!(saving.wait().is_err());
                }
            }
        }
    }

    #[cfg(feature = "screen")]
    #[test]
    fn a_look_is_written_once_and_brings_no_file_back() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (id, _, cert_pem, _) = identity::generate_self_signed().expect("gen");
        let mut store = TrustStore::load(tmp.path()).expect("load");
        let mut laptop = device(&id, &[]);
        laptop.cert_pem = cert_pem;
        store.keep(laptop).wait().expect("save");
        let file = tmp.path().join("trusted").join(format!("{id}.json"));
        let looked = |store: &mut TrustStore, at| {
            store.looked(&id, at, None, None);
            saving::all_until(Turn::Later).wait().expect("all");
        };
        let saved = || {
            let store = TrustStore::load(tmp.path()).expect("load");
            store.get(&id).expect("paired").last_look
        };
        assert_eq!(saved(), None);
        for at in [5, 3] {
            looked(&mut store, at);
            assert_eq!(saved(), Some(at), "the newest one, whatever the clock says");
        }
        #[cfg(unix)]
        {
            let mode = fs::metadata(&file).expect("stat").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        fs::write(&file, "not touched").expect("write");
        looked(&mut store, 3);
        assert_eq!(fs::read_to_string(&file).expect("read"), "not touched");
        fs::remove_file(&file).expect("remove");
        looked(&mut store, 6);
        assert!(!file.exists(), "somebody has ended the trust by hand");
        let slow = || saving::slow(&tmp.path().join("slow"));
        let disk = slow();
        let again = store.get(&id).expect("paired").clone();
        drop(store.keep(again));
        store.looked(&id, 7, None, None);
        drop(disk);
        saving::all_until(Turn::Later).wait().expect("all");
        assert_eq!(saved(), Some(7), "a new pair is written, too");
        let disk = slow();
        store.looked(&id, 8, None, None);
        store.looked(&id, 9, None, None);
        fs::remove_file(&file).expect("remove");
        drop(disk);
        saving::all_until(Turn::Later).wait().expect("all");
        assert!(!file.exists(), "the second one knows it, too");
        store.looked("somebody", 7, None, None);
        store.looked("somebody", 7, None, Some(1));
        assert!(store.get("somebody").is_none());
    }

    #[cfg(feature = "screen")]
    #[test]
    fn a_look_has_one_end() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (id, _, cert_pem, _) = identity::generate_self_signed().expect("gen");
        let mut store = TrustStore::load(tmp.path()).expect("load");
        let mut laptop = device(&id, &[]);
        laptop.cert_pem = cert_pem;
        store.keep(laptop).wait().expect("save");
        for (at, seconds, saved) in [
            (5, Some(1), (None, None)),
            (5, None, (Some(5), None)),
            (6, Some(1), (Some(5), None)),
            (5, Some(60), (Some(5), Some(60))),
            (5, Some(59), (Some(5), Some(60))),
            (5, None, (Some(5), Some(60))),
            (5, Some(61), (Some(5), Some(61))),
            (6, None, (Some(6), None)),
        ] {
            store.looked(&id, at, None, seconds);
            saving::all_until(Turn::Later).wait().expect("all");
            let read = TrustStore::load(tmp.path()).expect("load");
            let read = read.get(&id).expect("paired");
            assert_eq!(
                (read.last_look, read.last_look_for),
                saved,
                "{at} {seconds:?}"
            );
        }
    }

    #[cfg(feature = "screen")]
    const DAY: i64 = 86_400;

    /// A store with one paired computer, and its ID.
    #[cfg(feature = "screen")]
    fn with_one(folder: &Path) -> (TrustStore, String) {
        let (id, _, cert_pem, _) = identity::generate_self_signed().expect("gen");
        let mut store = TrustStore::load(folder).expect("load");
        let mut laptop = device(&id, &[]);
        laptop.cert_pem = cert_pem;
        store.keep(laptop).wait().expect("save");
        (store, id)
    }

    /// Each look counts at its start, on its day, in memory and on the disk. A later one takes the place of none.
    #[cfg(feature = "screen")]
    #[test]
    fn every_look_counts() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (mut store, id) = with_one(tmp.path());
        // Noon of a day in 2026.
        let noon = 20_600 * DAY + DAY / 2;
        let midnight = noon + DAY / 2;
        // When it began, or its end, and what is known then.
        for (at, seconds, looks) in [
            // A long one, and a short one after it.
            (noon, None, vec![(noon, 1)]),
            (noon, Some(7200), vec![(noon, 1)]),
            (noon + 9000, None, vec![(noon, 2)]),
            (noon + 9000, Some(2), vec![(noon, 2)]),
            // The same one is heard of again.
            (noon + 9000, None, vec![(noon, 2)]),
            (midnight - 1, None, vec![(noon, 3)]),
            (midnight, None, vec![(noon, 3), (midnight, 1)]),
            // The clock is set to and fro: each day is there once, with its first look.
            (noon - 5, None, vec![(midnight, 1), (noon - 5, 4)]),
            (midnight + 9, None, vec![(noon - 5, 4), (midnight, 2)]),
            (-5, None, vec![(noon - 5, 4), (midnight, 2), (-5, 1)]),
            (5, None, vec![(noon - 5, 4), (midnight, 2), (-5, 1), (5, 1)]),
        ] {
            store.looked(&id, at, None, seconds);
            assert_eq!(store.get(&id).expect("paired").looks, looks, "{at}");
            saving::all_until(Turn::Later).wait().expect("all");
            let read = TrustStore::load(tmp.path()).expect("load");
            // A start before 1970 is no time in the file.
            let looks: Vec<_> = looks.into_iter().filter(|(at, _)| *at >= 0).collect();
            assert_eq!(read.get(&id).expect("paired").looks, looks, "{at}");
        }

        // A right that is taken away, or a new name, leaves them. Forgotten here, a new pair has none.
        drop(store.deny(&id, &["a"]));
        let looks = store.get(&id).expect("paired").looks.len();
        assert_eq!(looks, 4);
        let mut again = store.get(&id).expect("paired").clone();
        drop(store.remove(&id));
        assert!(store.gone_json().is_empty());
        again.looks = Looks::new();
        drop(store.keep(again));
        store.looked(&id, noon, None, None);
        assert_eq!(store.get(&id).expect("paired").looks, [(noon, 1)]);
    }

    #[cfg(feature = "screen")]
    #[test]
    fn many_looks_push_no_day_out() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (mut store, id) = with_one(tmp.path());
        let first = 20_600 * DAY;
        store.looked(&id, first, None, None);
        for second in 0..5000 {
            store.looked(&id, first + 20 * DAY + second, None, None);
        }
        let looks = |store: &TrustStore| store.get(&id).expect("paired").looks.clone();
        assert_eq!(looks(&store), [(first, 1), (first + 20 * DAY, 5000)]);
        // Only the days count, and not how long ago they are. Of too many the one goes that came first.
        for day in 100..140 {
            store.looked(&id, first + day * DAY, None, None);
            store.looked(&id, first + day * DAY + 1, None, None);
        }
        let last: Vec<_> = (109..140).map(|day| (first + day * DAY, 2)).collect();
        assert_eq!(looks(&store), last);
        assert_eq!(last.len(), 31);
        // The clock goes back to the oldest one. It is counted there, and nothing goes.
        store.looked(&id, first + 109 * DAY + 5, None, None);
        let (all, newest) = (looks(&store), (first + 109 * DAY, 3));
        assert_eq!((all.len(), all.last()), (31, Some(&newest)));
        saving::all_until(Turn::Later).wait().expect("all");
        assert_eq!(looks(&TrustStore::load(tmp.path()).expect("load")), all);
    }

    /// Whatever stands there, the computer stays paired, and the last look counts.
    #[cfg(feature = "screen")]
    #[test]
    fn looks_that_cannot_be_read_cost_only_themselves() {
        // Ours has no list with parts of several kinds.
        use serde_json::json;

        let tmp = tempfile::tempdir().expect("tempdir");
        let (mut store, id) = with_one(tmp.path());
        let last = 20_600 * DAY + 7;
        store.looked(&id, last, None, None);
        saving::all_until(Turn::Later).wait().expect("all");
        let dir = tmp.path().join("trusted");
        let [pair, note] = ["json", "gone"].map(|end| dir.join(format!("{id}.{end}")));
        let text = fs::read_to_string(&pair).expect("read");
        let many: Vec<_> = (0..1000).map(|day| (day * DAY, 1)).collect();
        let mut of_many = many[970..].to_vec();
        of_many.push((last, 1));
        for (looks, read) in [
            // Of an older version.
            (Value::Null, vec![(last, 1)]),
            (json!(5), vec![(last, 1)]),
            (json!("many"), vec![(last, 1)]),
            (json!([["x"], 5, null, [], [5], [5, "x"]]), vec![(last, 1)]),
            (json!([[-5, 1], [5, -1], [5, 1.5]]), vec![(last, 1)]),
            (json!([[1_u64 << 60, 1], [5, 1_u64 << 60]]), vec![(last, 1)]),
            // None is no look, and the last one is one.
            (json!([[5, 0], [last, 0]]), vec![(last, 1)]),
            // The day of the last one is missing.
            (json!([[5, 2]]), vec![(5, 2), (last, 1)]),
            (json!([[5, 2], [last - 7, 3]]), vec![(5, 2), (last - 7, 3)]),
            // One day twice, and more than there can be.
            (
                json!([[9, u32::MAX], [last, 1], [5, 2]]),
                vec![(last, 1), (5, u32::MAX)],
            ),
            (json!(many), of_many),
        ] {
            let mut file: Value = serde_json::from_str(&text).expect("JSON");
            file["looks"] = looks.clone();
            fs::write(&pair, file.to_string()).expect("write");
            let gone = json!({ "name": "a", "lastLook": last, "looks": looks });
            fs::write(&note, gone.to_string()).expect("write");
            let store = TrustStore::load(tmp.path()).expect("load");
            let device = store.get(&id).expect("still paired");
            assert_eq!((device.last_look, &device.looks), (Some(last), &read));
            assert_eq!(store.gone_json()[0]["looks"], json!(read), "{looks}");
        }
        // It never looked.
        let mut file: Value = serde_json::from_str(&text).expect("JSON");
        file["lastLook"] = Value::Null;
        file["looks"] = Value::Null;
        fs::write(&pair, file.to_string()).expect("write");
        let store = TrustStore::load(tmp.path()).expect("load");
        assert!(store.get(&id).expect("still paired").looks.is_empty());
    }

    /// It ends the pair, comes back and ends it again, and nobody here has read the first note.
    #[cfg(feature = "screen")]
    #[test]
    fn a_note_has_the_looks_of_the_one_before() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (mut store, id) = with_one(tmp.path());
        let pair = store.get(&id).expect("paired").clone();
        let day = |day: i64| (20_600 + day) * DAY;
        let end = |store: &mut TrustStore| {
            store.ended_there(&id);
            drop(store.remove(&id));
        };
        let says = |store: &TrustStore, last: i64, looks: &[(i64, u32)]| {
            saving::all_until(Turn::Later).wait().expect("all");
            for store in [store, &TrustStore::load(tmp.path()).expect("load")] {
                let note = &store.gone_json()[0];
                let is = (&note["lastLook"], &note["looks"]);
                assert_eq!(is, (&json!(last), &json!(looks)));
            }
        };
        for at in [day(0), day(1), day(1) + 9] {
            store.looked(&id, at, None, None);
        }
        // The service ends before the pair is gone, and hears the end once more.
        store.ended_there(&id);
        saving::all_until(Turn::Later).wait().expect("all");
        store = TrustStore::load(tmp.path()).expect("load");
        end(&mut store);
        let first = [(day(0), 1), (day(1), 2)];
        says(&store, day(1) + 9, &first);
        // A new pair that has not looked leaves it as it is.
        drop(store.keep(pair.clone()));
        end(&mut store);
        says(&store, day(1) + 9, &first);
        // The first picture of the look that was running is heard of after that.
        store.looked(&id, day(1) + 20, None, None);
        says(&store, day(1) + 20, &[(day(0), 1), (day(1), 3)]);
        drop(store.keep(pair.clone()));
        for at in [day(1) + 30, day(2)] {
            store.looked(&id, at, None, None);
        }
        end(&mut store);
        says(&store, day(2), &[(day(0), 1), (day(1), 4), (day(2), 1)]);
        // Who has read it has read all.
        store
            .has_read(&id, day(2))
            .expect("a note")
            .wait()
            .expect("gone");
        drop(store.keep(pair));
        store.looked(&id, day(3), None, None);
        end(&mut store);
        says(&store, day(3), &[(day(3), 1)]);
    }

    #[cfg(feature = "screen")]
    #[test]
    fn a_note_names_the_computer_as_its_sign_did() {
        let (id, _, cert_pem, _) = identity::generate_self_signed().expect("gen");
        for (signs, label, name) in [
            (&[Some("Laptop")][..], None, "Laptop"),
            // Both began in the same second. The first one was over then.
            (&[Some("Phone"), Some("Laptop")], None, "Laptop"),
            (&[Some("Laptop")], Some("Mine"), "Mine"),
            // A file without it.
            (&[None], None, "Studio"),
        ] {
            let tmp = tempfile::tempdir().expect("tempdir");
            let mut store = TrustStore::load(tmp.path()).expect("load");
            let mut laptop = device(&id, &[]);
            (laptop.cert_pem, laptop.label) = (cert_pem.clone(), None);
            drop(store.keep(laptop));
            for sign in signs {
                store.looked(&id, 5, *sign, None);
                store.looked(&id, 5, None, Some(0));
            }
            let mut now = store.get(&id).expect("paired").clone();
            (now.device_name, now.label) = ("Studio".to_owned(), label.map(str::to_owned));
            store.remember(now);
            saving::all_until(Turn::Later).wait().expect("all");
            let mut store = TrustStore::load(tmp.path()).expect("load");
            store.ended_there(&id);
            let note = &store.gone_json()[0];
            assert_eq!(
                (&note["name"], &note["lastLookFor"]),
                (&json!(name), &json!(0))
            );
        }
    }

    #[cfg(feature = "screen")]
    #[test]
    fn each_computer_leaves_its_own_note() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut store = TrustStore::load(tmp.path()).expect("load");
        let ids = [(); 2].map(|()| {
            let (id, _, cert_pem, _) = identity::generate_self_signed().expect("gen");
            let mut laptop = device(&id, &[]);
            laptop.cert_pem = cert_pem;
            drop(store.keep(laptop));
            id
        });
        let [first, second] = &ids;
        let notes = |store: &TrustStore| {
            let all = store.gone_json();
            let mut ids: Vec<_> = all.iter().map(|note| note["id"].clone()).collect();
            ids.sort_by_key(|id| id != first);
            ids
        };
        let again = store.get(first).expect("paired").clone();
        store.looked(first, 5, None, None);
        for id in &ids {
            store.ended_there(id);
            drop(store.remove(id));
        }
        assert_eq!(notes(&store), [json!(first)], "the second one never looked");
        // Its first picture is heard of now.
        store.looked(first, 6, Some("Late"), None);
        store.looked(second, 7, None, Some(1));
        store.looked(second, 7, Some("Late"), None);
        store.looked(second, 7, None, Some(8));
        saving::all_until(Turn::Later).wait().expect("all");
        let mut read = TrustStore::load(tmp.path()).expect("load");
        for store in [&store, &read] {
            assert_eq!(notes(store), [json!(first), json!(second)]);
            let all = store.gone_json();
            let note = all.iter().find(|note| note["id"] == **second).expect("one");
            let says = (&note["name"], &note["lastLook"], &note["lastLookFor"]);
            assert_eq!(says, (&json!("Late"), &json!(7), &json!(8)));
        }
        let saving = read.has_read(first, 5).expect("a note");
        saving.wait().expect("deleted");
        assert_eq!(notes(&read), [json!(second)]);
        let read = TrustStore::load(tmp.path()).expect("load");
        assert_eq!(notes(&read), [json!(second)]);

        // It pairs again, and is forgotten here.
        drop(store.keep(again.clone()));
        store.ended_there(first);
        drop(store.remove(first));
        drop(store.keep(again));
        drop(store.remove(first));
        store.looked(first, 9, None, None);
        let at = |note: &Value| note["lastLook"] == 9;
        assert!(!store.gone_json().iter().any(at));
    }

    #[cfg(feature = "screen")]
    #[test]
    fn a_note_stays_until_it_is_read() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (id, _, cert_pem, _) = identity::generate_self_signed().expect("gen");
        let dir = tmp.path().join("trusted");
        let (pair, note) = (
            dir.join(format!("{id}.json")),
            dir.join(format!("{id}.gone")),
        );
        let ends = || saving::all_until(Turn::Later).wait().expect("all");
        let load = || TrustStore::load(tmp.path()).expect("load");
        let mut store = load();
        let mut laptop = device(&id, &[]);
        (laptop.cert_pem, laptop.label) = (cert_pem, None);
        let end = |store: &mut TrustStore| {
            store.ended_there(&id);
            drop(store.remove(&id));
        };

        // It never looked, or is not paired.
        drop(store.keep(laptop.clone()));
        end(&mut store);
        end(&mut store);
        ends();
        assert!(store.gone_json().is_empty() && !pair.exists() && !note.exists());

        // It ends the pair while it looks.
        drop(store.keep(laptop.clone()));
        store.looked(&id, 5, None, None);
        store.looked(&id, 5, None, Some(0));
        end(&mut store);
        let says = |seconds: Option<u32>, name: &str, many: u32| {
            vec![
                json!({ "id": id, "name": name, "lastLook": 5, "lastLookFor": seconds, "looks": [(5, many)] }),
            ]
        };
        assert_eq!(store.gone_json(), says(Some(0), &laptop.device_name, 1));
        store.looked(&id, 4, None, Some(90));
        store.looked(&id, 5, None, Some(60));
        store.looked(&id, 5, None, Some(59));
        ends();
        assert!(!pair.exists());
        #[cfg(unix)]
        {
            let mode = fs::metadata(&note).expect("stat").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // The same computer pairs again, and somebody here forgets it.
        drop(store.keep(laptop.clone()));
        store.looked(&id, 6, None, None);
        drop(store.remove(&id));
        ends();
        for store in [&store, &load()] {
            assert_eq!(store.gone_json(), says(Some(60), &laptop.device_name, 1));
            assert!(store.get(&id).is_none());
        }

        // The next note takes its place, with the name that somebody here gave.
        laptop.label = Some("Mine".to_owned());
        drop(store.keep(laptop));
        store.looked(&id, 5, None, None);
        end(&mut store);
        ends();
        assert_eq!(load().gone_json(), says(None, "Mine", 1));

        // Somebody took the file away, or has read the note: then the end of the look does not bring it back.
        fs::remove_file(&note).expect("remove");
        store.looked(&id, 5, None, Some(1));
        ends();
        assert!(!note.exists());
        assert!(store.has_read(&id, 6).is_none() && store.has_read("a", 5).is_none());
        let read = store.has_read(&id, 5).expect("there is one");
        read.wait().expect("a file that is gone is no mistake");
        store.looked(&id, 5, None, Some(1));
        ends();
        assert!(store.gone_json().is_empty() && !note.exists());

        // What is no note costs nothing else.
        let good = r#"{"name":"a","lastLook":5,"lastLookFor":-1}"#;
        for (name, text) in [
            ("a b", good),
            (&*id, "{"),
            (&*id, r#"{"name":"a"}"#),
            (&*id, r#"{"name":1,"lastLook":5}"#),
            (&*id, r#"{"name":"a","lastLook":-5}"#),
        ] {
            fs::write(dir.join(format!("{name}.gone")), text).expect("write");
            assert!(load().gone_json().is_empty(), "{name} {text}");
        }
        fs::write(&note, good).expect("write");
        assert_eq!(load().gone_json(), says(None, "a", 1));
        let mut store = load();
        store
            .has_read(&id, 5)
            .expect("a note")
            .wait()
            .expect("gone");
        assert!(!note.exists());
    }

    /// S9 of plan 11: who gets the right back is asked again.
    #[test]
    fn always_goes_with_its_right() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut store = TrustStore::load(tmp.path()).expect("load");
        let mut laptop = device("a", &[features::SCREEN_LOOK, features::SCREEN_SHOW]);
        laptop.always_sees = Some(Token("abc".to_owned()));
        store.keep(laptop).wait().expect("save");
        for (id, stays) in [
            (features::SCREEN_SHOW, true),
            (features::SCREEN_LOOK, false),
        ] {
            store.set_allowed("a", &[id], false).expect("save");
            assert_eq!(
                store.get("a").map(|d| d.always_sees.is_some()),
                Some(stays),
                "{id}"
            );
        }
        let ids = [features::SCREEN_LOOK];
        store.set_allowed("a", &ids, true).expect("save");
        assert_eq!(store.get("a").map(|d| d.always_sees.is_some()), Some(false));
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

    #[test]
    fn a_device_whose_file_is_not_utf_8_is_skipped_and_kept_on_disk() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (id, _, certificate, _) = identity::generate_self_signed().expect("gen");
        let dir = tmp.path().join("trusted");
        fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join(format!("{id}.json"));
        let record = serde_json::json!({
            "deviceId": id,
            "deviceName": "Desk",
            "deviceType": "desktop",
            "protocolVersion": 8,
            "certificate": certificate,
            "pairedAt": 1_797_865_371
        });
        let mut record = serde_json::to_vec(&record).expect("encode");
        fs::write(&path, &record).expect("write");
        let store = TrustStore::load(tmp.path()).expect("load");
        assert!(store.get(&id).is_some(), "the same file as text");

        let name = record.windows(4).position(|part| part == b"Desk");
        record[name.expect("the name")] = 0xff;
        fs::write(&path, &record).expect("write");
        let store = TrustStore::load(tmp.path()).expect("load");
        assert!(store.get(&id).is_none());
        assert_eq!(fs::read(&path).expect("read"), record);
    }
}
