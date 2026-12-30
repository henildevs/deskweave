# 02: Identity, connection and pairing (KDE Connect protocol 8)

> **Built.** Two computers with Weave pair with a number of four digits now, see [23](23-connect.md); the 8-character code is for
> phones and other KDE Connect devices. Versions and limits are those of that time: today's stand in `Cargo.toml` and
> `scripts/budget.sh`.

## Goal

`deskweaved` gets its own device identity and talks the KDE Connect protocol, version 8:
- it announces itself with a UDP broadcast and answers other devices' announcements;
- it accepts and makes TCP connections, upgrades them to TLS with **real signature checks**,
  and exchanges identities;
- it pairs with the 8-character verification code, remembers paired devices, and refuses a
  paired device whose certificate changed;
- it handles `kdeconnect.ping` from paired devices;
- the CLI can list devices, connect by address, pair, accept, reject, unpair and ping.

It must interoperate with stock KDE Connect: a CI job pairs it with the real `kdeconnectd`.

**Not in this task:** mDNS, network-change handling and per-interface broadcasts (plan 02b),
payload transfers, and every plugin except ping.

## References

**KDE Connect** (the protocol we speak). Read these first:
- Spec: `protocol.md` in [kdeconnect-meta](https://invent.kde.org/network/kdeconnect-meta)
  @ `4be26c318610e4e0c00670da031b965af78fe02e`, sections "Device Discovery", "Device
  Connection", "Device Pairing", "Ping Plugin".
- Reference implementation: [kdeconnect-kde](https://invent.kde.org/network/kdeconnect-kde)
  @ `4c418e67385710f45ef548160e7c6b1755271dd2`:
  - `core/backends/lan/lanlinkprovider.cpp`: discovery, both handshake directions, rate
    limits, socket options, timeouts.
  - `core/deviceinfo.h`: the three identity packet shapes and their validation.
  - `core/backends/pairinghandler.cpp`, `.h`: the pairing state machine, 30 s timeout,
    30-minute clock check, verification key.
  - `core/sslhelper.cpp`: key type and certificate fields.
- `kdeconnect-proto` 0.2.1 (MIT): packet structs only, as a reference. **Do not depend on it**
  and do not copy its `transport/tls.rs` (see `docs/architecture.md` 4.2).

**TwinDesk** @ `1004343`:
- Behaviour: `linux/discovery.js`, `linux/identity.js`, `linux/hostpair.js`, `linux/link.js`,
  `shared/pairfail.js`, `shared/pairlimit.js`, `SECURITY.md`,
  `docs/guide/privacy-and-security.md`.
- Tests to port: `shared/test/pairfail.js`, `shared/test/pairlimit.js`,
  `shared/test/pairsync.js`, `shared/test/consent.test.js`, `shared/test/peer-kvm-auth.js`,
  `shared/test/link-memory.test.js`.
- Differences, beyond the standing ones in `docs/twindesk-reference.md`:
  - The pairing code is KDE Connect's verification key (both sides show the same 8
    characters and the user compares them), not TwinDesk's 6-digit commit/reveal code.
  - `pairsync.js`, `consent.test.js` and `link-memory.test.js` cover syncing settings between
    linked devices and per-device two-way switches. Those features do not exist yet: mark every
    case n/a with "feature not in scope (02)", except a case that checks only paired devices
    can change anything, which maps to the unpaired-packet tests below.
  - `peer-kvm-auth.js`: the rule "input only from an authorised peer" maps to "packets other
    than identity and pair are dropped from unpaired devices". Input itself comes in plan 04.

## Decisions for this task (summary)

| Topic | Decision |
|---|---|
| Protocol versions | Speak 8 only. Ignore peers below 8, as KDE Connect does. |
| Key | ECDSA P-384, `rcgen`, subject `CN=<deviceId>, O=KDE, OU=KDE Connect` |
| TLS library | `rustls` 0.23 with the `ring` provider, TLS 1.2 and 1.3 |
| Certificate checks | Our own verifiers. They check the handshake signature for real, then the identity code checks the CN and the pin. |
| Where pinning happens | After the handshake, before any packet is processed (one code path for both directions) |
| Discovery | UDP broadcast on 1716 to `255.255.255.255`. mDNS later (02b). |
| Ports | TCP: first free in 1716–1764. UDP: 1716. Both overridable for tests. |
| Local control | Control protocol version 2: requests get `args`, new commands |

## Files

Create:

```
crates/deskweave/src/identity.rs      own device ID, key, certificate, name
crates/deskweave/src/trust.rs         paired devices on disk
crates/deskweave/src/packet.rs        packet framing, identity/pair/ping bodies, validation
crates/deskweave/src/tls.rs           rustls configs and the two verifiers
crates/deskweave/src/limits.rs        rate limiter and pairing-failure lockout
crates/deskweave/src/pairing.rs       pairing state machine and verification code
crates/deskweave/src/link.rs          both handshake directions and the per-link task
crates/deskweave/src/discovery.rs     UDP announce and listen
crates/deskweave/src/devices.rs       registry of known and connected devices
crates/deskweave/src/fsutil.rs        atomic private file writes
crates/deskweave/tests/common/mod.rs  shared test helpers (daemon guard, raw peer)
crates/deskweave/tests/pairing.rs
crates/deskweave/tests/attacks.rs
crates/deskweave/tests/discovery.rs
crates/deskweave/tests/fixtures/spki_a.pem
crates/deskweave/tests/fixtures/spki_b.pem
scripts/interop-kdeconnect.sh
docs/protocol.md
```

Change: `crates/deskweave/Cargo.toml`, `crates/deskweave/src/lib.rs`,
`crates/deskweave/src/daemon.rs`, `crates/deskweave/src/bin/deskweave.rs`,
`crates/deskweave/src/bin/deskweaved.rs` (usage text only),
`crates/deskweave/tests/lifecycle.rs` (helper environment only),
`crates/deskweave/tests/deps.rs` (allow-list), `crates/deskweave-core/src/paths.rs`,
`crates/deskweave-core/src/ipc.rs`, `scripts/budget.sh`, `.github/workflows/ci.yml`.

## Dependencies

`crates/deskweave`, added to what plan 01 has:

| Crate | Version | Features |
|---|---|---|
| `tokio` | `=1.55.0` | add `sync` to the existing list |
| `serde` | `=1.0.230` | `derive` |
| `rustls` | `=0.23.49` | `default-features = false`, features `ring`, `std`, `tls12` |
| `tokio-rustls` | `=0.26.6` | `default-features = false`, features `ring`, `tls12` |
| `rcgen` | `=0.14.12` | `default-features = false`, features `crypto`, `pem`, `ring` |
| `x509-cert` | `=0.3.2` | `default-features = false`, features `std` |
| `socket2` | `=0.6.7` | `all` |
| `ring` | `=0.17.14` | default |

PEM parsing uses `rustls::pki_types::pem::PemObject` (part of `rustls-pki-types`, which `rustls`
already brings). Randomness and SHA-256 use `ring` (`ring::rand::SystemRandom`,
`ring::digest`).

Update the allow-list in `tests/deps.rs` to exactly: `deskweave-core`, `tokio`, `serde`,
`serde_json`, `log`, `env_logger`, `rustls`, `tokio-rustls`, `rcgen`, `x509-cert`, `socket2`,
`ring`.

Dev-dependencies, added: none. The raw test peer uses the normal dependencies.

After building, check that `aws-lc-rs`, `aws-lc-sys` and `cmake` are **not** in `Cargo.lock`.
Add that check to `tests/deps.rs` as a second test reading `../../Cargo.lock`.

## Folders and environment

`deskweave-core::paths` gains `config_dir()` and `data_dir()`, worked out as in
`docs/architecture.md` section 7, with the `DESKWEAVE_CONFIG_DIR` and `DESKWEAVE_DATA_DIR`
overrides. On macOS both are `~/Library/Application Support/deskweave` (from `$HOME`). On
Linux, `XDG_CONFIG_HOME` / `XDG_DATA_HOME`, else `$HOME/.config/deskweave` /
`$HOME/.local/share/deskweave`. No `HOME` and no override: `PathError::NoHome` with message
`no home folder: set HOME, or DESKWEAVE_CONFIG_DIR and DESKWEAVE_DATA_DIR`. Unit-test both in
the existing environment test function.

Environment variables the daemon reads (document them in the `deskweaved --help` usage text,
one per line):

| Variable | Default | Meaning |
|---|---|---|
| `DESKWEAVE_TCP_PORT` | unset: first free port in 1716–1764 | Exact TCP port. `0` = any free port. If the exact port is busy: log an error, exit 1. |
| `DESKWEAVE_UDP_PORT` | `1716` | UDP discovery port to listen on. `0` = do not listen. |
| `DESKWEAVE_DISCOVERY_TARGETS` | `255.255.255.255:1716` | Comma-separated `ip:port` list our announcement is sent to. Empty string = send nothing. |
| `DESKWEAVE_TEST_MODE` | unset | `1` = accept UDP announcements from loopback and TCP ports outside 1716–1764, and honour `DESKWEAVE_PAIR_TIMEOUT_MS`. For tests only. |
| `DESKWEAVE_PAIR_TIMEOUT_MS` | `30000` | Pairing timeout. Ignored unless test mode is on. |

The plan 01 tests must keep passing: in `tests/lifecycle.rs`, make the daemon helper also set
`DESKWEAVE_CONFIG_DIR` and `DESKWEAVE_DATA_DIR` to sub-folders of its temp folder,
`DESKWEAVE_TCP_PORT=0`, `DESKWEAVE_UDP_PORT=0` and `DESKWEAVE_DISCOVERY_TARGETS=` (empty).
Change nothing else in that file.

## Identity (`identity.rs`)

On start, before the runtime is built (plain `std::fs`):

1. Folders: `data_dir()/identity` (`0700`).
2. If `key.pem` and `cert.pem` both exist there, load them. The device ID is the certificate's
   subject CN. If loading or parsing fails, log an error and exit 1. **Never** silently make a
   new identity over a broken one: that would break every pairing.
3. If neither exists, create them:
   - Device ID: 16 bytes from `SystemRandom`, as 32 lowercase hex characters.
   - Key: `rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384)`.
   - Certificate: self-signed; subject `CN=<id>`, `O=KDE`, `OU=KDE Connect`; not before = now
     minus 365 days; not after = now plus 3650 days; serial = 20 random bytes with the top bit
     cleared; `is_ca = rcgen::IsCa::NoCa` (no basic-constraints extension, like KDE Connect's
     own certificates, because KDE Connect later uses our certificate as its own trust anchor
     when it verifies us). Add no other extensions.
   - Write `key.pem` (PKCS#8 PEM) and `cert.pem`, both `0600`, with `fsutil::write_private`.
4. If only one of the two exists: log an error and exit 1.

Device name, kept in `config_dir()/config.json` as `{"deviceName": "<name>"}`:
- If the file is missing, create it (folder `0700`, file `0600`) with the default name. Linux:
  the first line of `/proc/sys/kernel/hostname`. macOS: the output of `scutil --get
  ComputerName`, run once. Then sanitise (below). If the result is empty, use `Deskweave`.
- If the file exists, read `deviceName` and sanitise it. If it is missing, empty after
  sanitising, or the JSON is invalid: log a warning and use the default (do not rewrite the
  file).

Device type: always `"desktop"` in this task.

Rules from the spec, in `packet.rs`:
- `fn is_valid_device_id(s: &str) -> bool`: `^[a-zA-Z0-9_-]{32,38}$`, by hand (no regex).
- `fn sanitize_name(s: &str) -> String`: remove every `"',;:.!?()[]<>` character, then keep
  the first 32 characters (`char`s, not bytes). Trim spaces at both ends.

## Packets (`packet.rs`)

A packet is one JSON object followed by `\n`:

```json
{"id": 1797865371123, "type": "kdeconnect.ping", "body": {}}
```

- `id`: milliseconds since the Unix epoch when sent.
- `struct Packet { id: i64, packet_type: String /* "type" */, body: serde_json::Map<String, Value> }`.
  Extra top-level fields are ignored when reading. Payload fields are not used yet.
- `fn encode(&Packet) -> Vec<u8>` (JSON plus `\n`), `fn decode(&[u8]) -> Result<Packet, PacketError>`.
  A missing or non-object `body` is an error.

Constants: `PROTOCOL_VERSION: u16 = 8`, `MAX_IDENTITY_LEN = 8192`, `MAX_PACKET_LEN = 1_048_576`,
`TCP_PORT_MIN = 1716`, `TCP_PORT_MAX = 1764`, `UDP_PORT = 1716`.

The three identity shapes (field names exactly as in KDE Connect `core/deviceinfo.h`):

| Shape | Body fields |
|---|---|
| UDP announcement | `deviceId`, `deviceName`, `protocolVersion`, `tcpPort` |
| Plain-text connection identity (sent by the side that opened TCP) | `deviceId`, `deviceName`, `protocolVersion`, plus `targetDeviceId` and `targetProtocolVersion` **only when the target is known** |
| Encrypted identity (both sides, right after TLS) | `deviceId`, `deviceName`, `deviceType`, `protocolVersion`, `incomingCapabilities`, `outgoingCapabilities` |

Our capabilities in this task: incoming `["kdeconnect.ping"]`, outgoing `["kdeconnect.ping"]`.

Validation (copy KDE Connect's rules):
- A UDP announcement is valid if `type` is `kdeconnect.identity` and `deviceId` is a valid ID.
- An identity (plain-text or encrypted) is valid if `type` is `kdeconnect.identity`,
  `deviceId` is valid, and `deviceName` is not empty after sanitising.
- A missing `protocolVersion` counts as 0.

Pair and ping bodies:
- `kdeconnect.pair`: `{"pair": true, "timestamp": <seconds since epoch>}` to request,
  `{"pair": true}` to accept, `{"pair": false}` to reject, cancel or unpair.
- `kdeconnect.ping`: `{}`, or `{"message": "<text>"}`. Never log the message.

## TLS (`tls.rs`)

- One `Arc<rustls::crypto::CryptoProvider>` from `rustls::crypto::ring::default_provider()`,
  protocol versions TLS 1.3 and TLS 1.2.
- **When we opened the TCP connection, we are the TLS server.** `ServerConfig` with our
  certificate and key and a client-certificate verifier that **requires** a client
  certificate (`client_auth_mandatory` returns true, `root_hint_subjects` returns `&[]`).
- **When the peer opened it, we are the TLS client.** `ClientConfig` through
  `.dangerous().with_custom_certificate_verifier(...)` and `with_client_auth_cert(...)` with our
  certificate. Server name: `ServerName::IpAddress` of the peer's IP. No SNI hostname.
- One struct `PeerCertVerifier` implements both `ServerCertVerifier` and `ClientCertVerifier`:
  - certificate check: the certificate must parse with `ParsedCertificate` of rustls (until
    December 2026 with all of `x509-cert`, which took 24 KB more) and have a subject CN that
    is a valid device ID. Nothing else here: no chain, no dates, no name (self-signed by design).
    The CN and pin checks happen after the handshake (below).
  - **signature checks:** `verify_tls12_signature` and `verify_tls13_signature` must call
    `rustls::crypto::verify_tls12_signature` / `verify_tls13_signature` with
    `provider.signature_verification_algorithms`. They must never return success without
    checking. This is the bug in `kdeconnect-proto` that this design exists to avoid.
  - `supported_verify_schemes`: `provider.signature_verification_algorithms.supported_schemes()`.
- Handshake time limit: 5 s. On failure: `warn!("tls handshake failed with {addr}: {err}")`
  and close.

After the handshake, keep the peer's end-entity certificate DER from
`peer_certificates()[0]`.

Helpers in `tls.rs`, unit-tested:
- `fn cert_device_id(der: &[u8]) -> Option<String>`: subject CN.
- `fn cert_spki_der(der: &[u8]) -> Vec<u8>`: the `SubjectPublicKeyInfo`, DER-encoded.

## Sockets

For every TCP connection, both directions: `TCP_NODELAY` on; keepalive with first probe after
30 s, interval 10 s, 3 retries (`socket2::TcpKeepalive`); on Linux also `TCP_USER_TIMEOUT`
60 s. Use `socket2::SockRef` on the tokio stream.

TCP listener: IPv4 `0.0.0.0`. Port from `DESKWEAVE_TCP_PORT`, else try 1716 to 1764 in order
and take the first that binds. None free: log an error, exit 1.

UDP socket (when `DESKWEAVE_UDP_PORT` is not `0`): created with `socket2`, `SO_REUSEADDR` and
`SO_REUSEPORT` (so KDE Connect or GSConnect on the same machine can share 1716),
`SO_BROADCAST`, bound to `0.0.0.0:<port>`, then made non-blocking and turned into a
`tokio::net::UdpSocket`. When the UDP port is `0`, announcements are sent from a send-only
socket bound to `0.0.0.0:0` with `SO_BROADCAST`.

## Discovery (`discovery.rs`)

**Announcing.** Once the TCP listener is up, send one UDP announcement (our `tcpPort` is the
real listening port) to every address in `DESKWEAVE_DISCOVERY_TARGETS`. Again on the `refresh`
command. Never on a timer. Since plan 21c, computers that got lost are called every few minutes (`missing.rs`).

**Listening.** For each datagram (read up to 8192 bytes; ignore longer ones):
1. Ignore it if the sender is loopback, unless test mode is on.
2. Rate-limit by sender IP (below). Ignore when limited.
3. Decode it. Ignore it unless it is a valid UDP announcement.
4. Ignore our own device ID.
5. Ignore `protocolVersion < 8` (`debug` log).
6. Ignore `tcpPort` outside 1716–1764, unless test mode is on.
7. Rate-limit by device ID. Ignore when limited.
8. Ignore it if that device already has a link.
9. Otherwise open an outgoing connection to `sender_ip:tcpPort`, with the target device ID and
   protocol version known.

If that outgoing TCP connection cannot be made, send our announcement back to the sender: to
`sender_ip:1716`, or in test mode to the datagram's source port. This is KDE Connect's "reverse
connection".

## Connections (`link.rs`)

### Outgoing (we open TCP; we become the TLS server)

Started by discovery or by the `connect` command.
1. TCP connect, 5 s limit. Set the socket options.
2. Send our plain-text connection identity (with `targetDeviceId` and `targetProtocolVersion`
   only when known).
3. TLS server handshake.
4. Identity exchange (below).

### Incoming (they open TCP; we become the TLS client)

1. On accept, rate-limit by peer IP. If limited, close at once.
2. Read one line, at most 8192 bytes, within 1 s. Too long or too slow: close.
3. It must be a valid identity. If `targetDeviceId` is present it must equal our ID; if
   `targetProtocolVersion` is present it must be 8; `protocolVersion` must be at least 8.
   Otherwise close, with a `debug` log saying which rule failed.
4. Rate-limit by its device ID; if limited, close.
5. TLS client handshake.
6. Identity exchange.

### Identity exchange (both directions)

1. Send our encrypted identity.
2. Read theirs: one line, at most 8192 bytes, within 1 s.
3. It must be a valid identity, and:
   - `protocolVersion` equals the one seen before TLS (from the announcement or the plain-text
     identity), when one was seen;
   - `deviceId` equals the one seen before TLS, when one was seen;
   - `deviceId` equals the certificate's CN;
   - `deviceId` is not our own.
4. If the device is in the trust store: the certificate DER must be **byte-for-byte equal** to
   the stored one. If not: `warn!("certificate changed for {id}, refusing connection")`, close.
   Also refuse when the stored `protocolVersion` is higher than the new one (downgrade).
5. Hand the link to the registry (below). Log
   `info!("connected \"{name}\" ({id}) at {ip}:{port} paired={paired}")`.

### The registry (`devices.rs`)

`Rc<RefCell<Registry>>` shared by all tasks on the single thread. A device entry has: ID,
name, type, protocol version, paired flag, pair state, verification code (while pairing),
current link (if any), peer address, `pings_received` counter, certificate DER (from the link
or the trust store), and the time it last connected.

Adding a link:
- The device already has a link with the **same** certificate: close the old link, keep the
  new one (KDE Connect replaces the socket).
- It has a link with a **different** certificate: refuse the new one.
- Not paired, and there are already 42 unpaired links: refuse the new one (`debug` log).

### The link task

One `tokio::task::spawn_local` task per link. It owns the TLS stream and a
`tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>` for outgoing packets. It `select!`s over:
reading the next line (at most 1 MiB, else close the link), the outgoing queue, and the
pairing timer when one is running. Nothing else wakes it.

Incoming packets:
- `kdeconnect.identity` after the exchange: ignore.
- `kdeconnect.pair`: the pairing state machine.
- Any other type from an **unpaired** device: drop, `debug` log.
- `kdeconnect.ping` from a paired device: increment `pings_received`,
  `info!("ping from \"{name}\" ({id})")`.
- Other types from a paired device: ignore, `debug` log.

When the link ends: remove it from the registry, cancel pairing in progress (the state goes
back to not paired; nothing is sent), and log `info!("disconnected \"{name}\" ({id})")`.

## Pairing (`pairing.rs`)

A pure state machine, unit-tested without sockets. States: `NotPaired`, `Requested` (we
asked), `RequestedByPeer`, `Paired`. Inputs: our commands, received `kdeconnect.pair`
packets, and the timer. Outputs: packets to send, trust store changes, and log lines.

Received `pair: true`:

| State | Action |
|---|---|
| `Requested` | stop timer → `Paired`, store trust |
| `RequestedByPeer` | ignore (a second request before the first timed out) |
| `Paired`, no `timestamp` | ignore (an accept from a device we already trust) |
| `Paired`, with `timestamp` | remove trust, log `unpaired`, then handle as `NotPaired` |
| `NotPaired` | no `timestamp`: ignore. Timestamp more than 1800 s from now: ignore, `info` log `pairing refused: device clocks are out of sync`. Peer address locked out (below): ignore, `debug` log. Otherwise → `RequestedByPeer`, start timer, compute the code, `info!("pair request from \"{name}\" ({id}) code {code}")` |

Received `pair: false`:

| State | Action |
|---|---|
| `NotPaired` | ignore |
| `Requested` | stop timer → `NotPaired` (they refused) |
| `RequestedByPeer` | stop timer → `NotPaired`, count a failure for the address (they cancelled) |
| `Paired` | remove trust → `NotPaired`, `info!("unpaired \"{name}\" ({id})")` |

Our commands:

| Command | State | Action |
|---|---|---|
| `pair` | `NotPaired` | send `{"pair": true, "timestamp": now}` → `Requested`, start timer, compute the code |
| `pair` | `RequestedByPeer` | same as `accept` |
| `pair` | `Requested` | error `bad_state`: `pairing already requested` |
| `pair` | `Paired` | error `bad_state`: `already paired` |
| `accept` | `RequestedByPeer` | send `{"pair": true}` → `Paired`, store trust, `info!("paired with \"{name}\" ({id})")` |
| `accept` | other | error `bad_state`: `no pairing request from this device` |
| `reject` | `RequestedByPeer` | send `{"pair": false}` → `NotPaired`, count a failure for the address |
| `reject` | `Requested` | send `{"pair": false}` → `NotPaired` |
| `reject` | other | error `bad_state`: `no pairing in progress` |
| `unpair` | `Paired`, connected | send `{"pair": false}`, remove trust → `NotPaired` |
| `unpair` | `Paired`, offline | remove trust only |
| `unpair` | other | error `bad_state`: `not paired` |

Timer (30 s, or `DESKWEAVE_PAIR_TIMEOUT_MS` in test mode): in `Requested` or
`RequestedByPeer`, send `{"pair": false}` → `NotPaired`; in `RequestedByPeer` also count a
failure for the address.

Log `info!("paired with \"{name}\" ({id})")` on every entry into `Paired`.

Since 06a there is a fifth state, `AcceptedByPeer`: we asked with `"confirm": true`, the other side has said yes, and our
user has not yet. `docs/protocol.md` has its rules. And a request that ends with its link counts as a failure too.

**Verification code** (KDE Connect `PairingHandler::verificationKey`): take both devices'
`SubjectPublicKeyInfo` DER. Compare the two byte strings lexicographically; the **greater**
comes first. SHA-256 over `greater || lesser || timestamp`, where `timestamp` is the pairing
timestamp in seconds as decimal ASCII digits. The code is the first 8 hex digits of the digest,
**upper case**. It exists only in `Requested` and `RequestedByPeer`, and uses the timestamp of
the request (ours, or the one we received).

Unit test with these vectors (save them as `tests/fixtures/spki_a.pem` and
`tests/fixtures/spki_b.pem`, and load them from `pairing.rs` tests with `include_str!`):

```
-----BEGIN PUBLIC KEY-----
MHYwEAYHKoZIzj0CAQYFK4EEACIDYgAEYwfEQZdrOTYaSxa4KLUQ0K3fRBZPrOfk
NVUKNgGQD1bd5L3uD1A5nnS3CAYiW4BS+Q3PpslG4RveNXjCUNL4SGfuWXHLm+C7
ofkSuEcLQZ7DGkDKtGgZxOpOMz1tpsSy
-----END PUBLIC KEY-----
```

```
-----BEGIN PUBLIC KEY-----
MHYwEAYHKoZIzj0CAQYFK4EEACIDYgAE6GA4Fb6DthdtzgzfeM5EbTg4T9qYr8on
GKNFseXVaLeKVrm8r7vs5pJGLCOHeAV5eNmtMT3Kq/s3Xtw8ep8RynR2g1BpM4Io
+a8VoGh//zy+AJpNav3Sf5GQ1OCmktcR
-----END PUBLIC KEY-----
```

With timestamp `1797865371`, the code is `2824D91B` whichever key is "ours". Concatenating in
the wrong order gives `ED3DFAC3`; the test must assert that this value is **not** produced.

## Limits (`limits.rs`)

Pure structs, given `now: Instant` by the caller, unit-tested without sleeping.

- `RateLimiter<K>`: `fn limited(&mut self, key: K, now: Instant) -> bool`. True if the same key
  was seen less than 500 ms ago. Entries older than 500 ms are dropped (at most once per
  500 ms). With 1024 keys tracked, a new key is limited. Used three times: UDP sender IP, TCP
  peer IP, device ID.
- `PairFailures`: `fn record(&mut self, ip: IpAddr, now)` and `fn locked(&self, ip, now) -> bool`.
  Locked when 5 failures from that IP fall within the last 10 minutes. Tracks at most 1024 IPs;
  when full, drop the IP whose newest failure is oldest. Port these cases from TwinDesk
  `shared/test/pairfail.js`: 4 failures do not lock, the 5th does; other addresses are not
  affected; the lock ends when the oldest failure leaves the window.

## Trust store (`trust.rs`)

One file per paired device: `data_dir()/trusted/<deviceId>.json`, folder `0700`, file `0600`.

```json
{"deviceId": "...", "deviceName": "...", "deviceType": "phone", "protocolVersion": 8,
 "certificate": "-----BEGIN CERTIFICATE-----\n...", "pairedAt": 1797865371}
```

- Loaded once at start. A file that fails to parse, or whose certificate CN does not equal its
  `deviceId` or its file name: log a warning and skip it (do not delete it).
- Written with `fsutil::write_private`, removed on unpair.
- On every connection of a paired device, if its name or type changed, rewrite the file.

`fsutil::write_private(path, bytes)`: write `<path>.tmp` with mode `0600`, `sync_all`, rename
over `path`, then `sync_all` the folder. Port the cases of TwinDesk `shared/test/atomicfile.js`
that apply (an interrupted write never leaves a half file; the mode is `0600`).

## Control protocol version 2 (`deskweave-core::ipc`)

- `IPC_VERSION = 2`.
- `Request` gains `#[serde(default)] pub args: serde_json::Map<String, Value>`.
- `ErrorCode` gains `BadArgs`, `NotFound`, `NotConnected`, `BadState`.
- Unknown fields stay ignored; requests without `args` stay valid.

Commands (all existing ones keep working):

| `cmd` | `args` | `result` | Errors |
|---|---|---|---|
| `status` | | adds `device_id`, `device_name`, `tcp_port`, `udp_port` (0 when off) | |
| `devices` | | `{"devices": [Device...]}` sorted by name, then ID | |
| `connect` | `{"address": "ip:port"}` | `{"connecting": true}`; the result shows up in `devices` | `bad_args` (missing or unparsable) |
| `refresh` | | `{"announced": <number of targets>}` | |
| `pair` | `{"id": "..."}` | `{"pair_state": "requested"}` or `{"pair_state": "paired"}` | `bad_args`, `not_found`, `not_connected`, `bad_state` |
| `accept` | `{"id"}` | `{"pair_state": "paired"}` | same |
| `reject` | `{"id"}` | `{"pair_state": "not_paired"}` | same |
| `unpair` | `{"id"}` | `{"pair_state": "not_paired"}` | `bad_args`, `not_found`, `bad_state` |
| `ping` | `{"id"}` | `{"sent": true}` | `bad_args`, `not_found`, `not_connected`, `bad_state` (not paired) |

Error order for `pair`, `accept`, `reject` and `ping`: first `bad_args`, then `not_found` (ID
unknown), then `not_connected` (the device has no link), then `bad_state` (the tables in
Pairing). For `unpair`: `bad_args`, `not_found`, `bad_state`.

`Device` object:

```json
{"id": "...", "name": "...", "type": "desktop", "paired": true, "connected": true,
 "address": "192.168.1.20:1716", "pair_state": "paired", "verification": null,
 "pings_received": 0}
```

`pair_state` is one of `not_paired`, `requested`, `requested_by_peer`, `paired`.
`verification` is the 8-character code while `requested` or `requested_by_peer`, else null.
`address` is null when not connected. Devices that are only in the trust store are listed with
`connected: false`. Devices that were connected but are not paired disappear when their link
ends.

## CLI (`deskweave`)

New commands. `<id>` is a full device ID; later a name or the start of an ID does, too.

| Command | Output on success |
|---|---|
| `deskweave devices` | one line per device: `<name>  <id>  <state>  <online>`, where `<state>` is `paired`, `not paired`, `pairing requested (code XXXXXXXX)` or `wants to pair (code XXXXXXXX)`, and `<online>` is `connected` or `offline`. No devices: `no devices` |
| `deskweave devices --json` | the `devices` array as one line of JSON |
| `deskweave connect <ip:port>` | `connecting to <ip:port>` |
| `deskweave refresh` | `announced to <n> address(es)` |
| `deskweave pair <id>` | `pairing requested` or `paired` |
| `deskweave accept <id>` | `paired` |
| `deskweave reject <id>` | `rejected` |
| `deskweave unpair <id>` | `unpaired` |
| `deskweave ping <id>` | `ping sent` |
| `deskweave status` | as before, plus a second line: `device <name> (<id>), tcp <port>, udp <port or off>` |

A missing `<id>` or address: `deskweave: missing argument` plus usage, exit 2. Daemon errors:
`error: <message>`, exit 1. Update the usage text to list every command.

## The ready line

Change the daemon's ready log to
`ready socket=<path> pid=<pid> device=<id> tcp=<port> udp=<port>` (`udp=0` when off). Tests
read the TCP port from this line.

## Tests

General rules: every daemon gets its own temp folder with `config`, `data` and `runtime`
sub-folders, `DESKWEAVE_TCP_PORT=0`, `DESKWEAVE_TEST_MODE=1`, and
`DESKWEAVE_DISCOVERY_TARGETS=` unless the test needs discovery. Put the daemon helper (start,
wait for ready, parse the ready line, run the CLI, read `devices --json`, wait until a
condition holds with a 3 s limit, kill on drop) in `tests/common/mod.rs`, and make
`lifecycle.rs` use it only if that needs no other change to `lifecycle.rs`; otherwise leave
`lifecycle.rs` with its own helper.

Because of the 500 ms rate limit, a test that reconnects the same pair of daemons waits 600 ms
first. The total sleeping in one test may go up to 3 s in this task.

**Unit tests** (in the modules):
1. `is_valid_device_id`: accepts 32 hex, 38 characters with `_` and `-`; rejects 31, 39, a
   space, `.`, and non-ASCII.
2. `sanitize_name`: removes each forbidden character, cuts at 32 characters (test with a
   multi-byte character at position 32), trims spaces; `"..."` becomes empty.
3. Each identity shape encodes exactly the listed fields (compare as JSON values).
4. `decode` rejects a non-object `body`, a missing `type`, and invalid JSON.
5. Verification code vectors above, both argument orders, and the wrong-order value.
6. Every row of both pairing tables and the command table, plus the timer, as separate tests.
7. The 1800 s clock rule: 1800 s off is accepted, 1801 s is refused, both directions.
8. `RateLimiter` and `PairFailures` cases above.
9. `cert_device_id` and `cert_spki_der` on a certificate made by our identity code; the SPKI
   bytes equal `rcgen`'s public key DER.
10. Identity: a new identity has a 32-hex ID equal to the CN, the files are `0600`; loading it
    again gives the same ID; only one of the two files present → error.
11. Trust store: save, load, remove; a file whose CN does not match is skipped.

**`tests/pairing.rs`** (two real daemons A and B on loopback):
1. `connect`: A connects to B; within 3 s both list each other as connected, not paired, with
   the right names.
2. Pairing: A `pair` B. Both show the same 8-character `verification`; A is `requested`, B is
   `requested_by_peer`. B `accept`. Both become `paired`; `data/trusted/<id>.json` exists on
   both sides, mode `0600`, folder `0700`; both logs have `paired with`.
3. Reject: A pairs, B rejects: both `not_paired`, no trust files.
4. Timeout: with `DESKWEAVE_PAIR_TIMEOUT_MS=300`, A pairs, nobody answers: both back to
   `not_paired` within 1 s.
5. Peer-initiated plus our `pair`: B pairs A, then A runs `pair` (not `accept`): both paired.
6. Ping: after pairing, A pings B: B's `pings_received` becomes 1 and its log has
   `ping from`. Before pairing, `ping` gives `bad_state`.
7. Restart: after pairing, stop A, start A again with the same folders, wait 600 ms, connect
   again: both `paired` without asking again (the pinned certificate matched).
8. Unpair from A while connected: both `not_paired`, trust files gone on both sides.
9. Unpair while offline: pair, stop B, `unpair` B on A: A's trust file is gone, the command
   succeeds.
10. Errors: `pair` with an unknown ID gives `not_found`; `ping` to a paired device that is
    offline gives `not_connected`; `accept` with nothing pending gives `bad_state`; `pair`
    without an ID gives `bad_args`; `connect` with `not-an-address` gives `bad_args`.
11. Status: `status --json` has `ipc == 2`, the device ID from the ready line, and the TCP port.

**`tests/attacks.rs`** (a "raw peer" written in the test with `tokio`, `tokio-rustls`,
`rustls` and `rcgen`, so it can misbehave on purpose):

The raw peer must be able to: make a certificate with any CN; present a certificate together
with **an unrelated private key** (build a `rustls::sign::CertifiedKey` from the certificate and
a different key with `provider.key_provider.load_private_key`, and serve it through a custom
`ResolvesServerCert` / `ResolvesClientCert`, so rustls does not check that they match); open TCP
to a daemon or listen for one; send any plain-text identity line; act as TLS server or client.

1. **Stolen certificate, daemon as TLS client:** A and B paired. The raw peer opens TCP to A,
   claims to be B, and presents B's `cert.pem` with a freshly generated, different key. The
   handshake must fail (signature check) or the connection must close before any packet is
   processed. A still lists B as not connected, and A's log has `tls handshake failed`.
2. **Stolen certificate, daemon as TLS server:** same, but the raw peer listens and A connects
   to it with `connect`.
3. **Changed certificate:** the raw peer claims to be B with a new valid certificate whose CN
   is B's ID (its own matching key): A refuses with `certificate changed for`.
4. **CN mismatch:** certificate CN is a different valid ID than the identity's `deviceId`:
   closed, no link.
5. **Wrong target:** the plain-text identity has a `targetDeviceId` that is not A's: closed
   before TLS.
6. **Old protocol:** `protocolVersion: 7`: closed before TLS.
7. **Too big:** 9000 bytes without a newline: closed.
8. **Silent:** connect and send nothing: closed within 1.5 s.
9. **Bad ID:** `deviceId` with a `.` in it: closed.
10. **Identity switch:** plain-text identity says ID X, encrypted identity says ID Y (with a
    matching certificate for Y): closed.
11. **Unpaired packets:** a raw peer that completes the handshake correctly but is not paired
    sends `kdeconnect.ping`: A's `pings_received` stays 0.
12. **Lockout:** with `DESKWEAVE_PAIR_TIMEOUT_MS=300`, the raw peer sends a pair request 5
    times and A rejects each with `reject`. The 6th request leaves A at `not_paired` (no
    `requested_by_peer`).

**`tests/discovery.rs`:**
1. A listens on a free UDP port P (find one by binding `127.0.0.1:0` and closing it). B has
   `DESKWEAVE_UDP_PORT=0` and `DESKWEAVE_DISCOVERY_TARGETS=127.0.0.1:P`. Within 3 s of B
   starting, A and B list each other as connected.
2. A with `DESKWEAVE_DISCOVERY_TARGETS=127.0.0.1:P` aimed at itself lists no devices after
   1 s (own announcement ignored).
3. Without test mode, A ignores an announcement from loopback (send one with a plain
   `std::net::UdpSocket` from the test): no devices after 1 s.
4. `refresh` returns `announced` equal to the number of targets.

## Interop with real KDE Connect: `scripts/interop-kdeconnect.sh`

Bash, `set -euo pipefail`, run as `scripts/interop-kdeconnect.sh target/release` on
`ubuntu-26.04`. It must print every step, and on any failure print the last 200 lines of both
daemons' logs.

1. Make a temp `HOME`, `XDG_RUNTIME_DIR` (`0700`) and Deskweave folders.
2. Run the rest under `dbus-run-session -- bash -c '...'` (or re-exec the script under it),
   with `QT_QPA_PLATFORM=offscreen` and `QT_LOGGING_RULES="kdeconnect.*.debug=true"`.
3. Start `kdeconnectd` (find it with `command -v kdeconnectd`, else
   `find /usr/lib -name kdeconnectd -type f | head -1`), logging to a file. Wait up to 10 s
   for `kdeconnect-cli --my-id` to print an ID: that is `KDE_ID`.
4. Start `deskweaved` with `DESKWEAVE_TCP_PORT=1717`, `DESKWEAVE_UDP_PORT=0`,
   `DESKWEAVE_DISCOVERY_TARGETS=` (empty), no test mode. Read our ID from the ready line:
   `DW_ID`.
5. `deskweave connect 127.0.0.1:1716`. Within 10 s: `kdeconnect-cli -l` lists `DW_ID` as
   reachable (`-a` lists only paired devices), and `deskweave devices --json` shows `KDE_ID`
   connected.
6. **KDE asks:** `kdeconnect-cli -d "$DW_ID" --pair`. Within 10 s our device list shows
   `KDE_ID` as `requested_by_peer`. `deskweave accept "$KDE_ID"`. Within 10 s
   `kdeconnect-cli --list-devices --id-only` and `-a` both include `DW_ID` as paired (use
   `kdeconnect-cli -l` output and check the paired marker), and ours shows `paired`.
7. **Ping from KDE:** `kdeconnect-cli -d "$DW_ID" --ping`. Within 5 s our `pings_received`
   is at least 1.
8. **Ping to KDE:** `deskweave ping "$KDE_ID"` exits 0 and KDE still lists us as reachable
   2 s later.
9. **Restart:** `deskweave stop`, start `deskweaved` again with the same folders, wait 1 s,
   `deskweave connect 127.0.0.1:1716`. Within 10 s both sides show each other as paired and
   connected, with no new pairing request. This is where KDE Connect verifies our pinned
   certificate. If it refuses it, do not change the certificate fields: report the KDE log
   lines under Questions.
10. **Unpair from our side:** `deskweave unpair "$KDE_ID"`. Within 10 s KDE no longer lists us
    as paired.
11. **We ask:** `deskweave pair "$KDE_ID"`. KDE accepts through D-Bus:
    `gdbus call --session --dest org.kde.kdeconnect --object-path
    "/modules/kdeconnect/devices/$DW_ID" --method org.kde.kdeconnect.device.acceptPairing`.
    Within 10 s both sides show paired. If the object path or method name differs in this
    KDE Connect version, find the right one with `gdbus introspect` and record it under
    Deviations.
12. Stop both daemons. Exit 0.

## CI changes (`.github/workflows/ci.yml`)

Add a job `interop` on `ubuntu-26.04`: checkout, `rustup show active-toolchain`, rust-cache,
`sudo apt-get update`, `sudo apt-get install -y --no-install-recommends kdeconnect dbus
libglib2.0-bin`, `cargo build --release --locked`, `scripts/interop-kdeconnect.sh
target/release`. Time limit 20 minutes. Change no other job. (The architect adds `interop` to
the required checks after merging.)

## Budgets (`scripts/budget.sh`)

TLS and the protocol make the daemon bigger. New limits (change only these numbers):

| Check | Linux | macOS Intel |
|---|---|---|
| `deskweaved` file size | ≤ 4 194 304 bytes (4 MiB) | ≤ 4 194 304 bytes |
| `deskweaved` RSS after 10 s idle | ≤ 6 144 KiB | ≤ 8 192 KiB (unchanged) |

All other budgets stay the same, including **1 thread** and **≤ 20 ms CPU in 30 s idle**.
Also make the script set `DESKWEAVE_CONFIG_DIR` and `DESKWEAVE_DATA_DIR` inside its temp folder
and `DESKWEAVE_DISCOVERY_TARGETS=` (empty), and leave the ports at their defaults so a real
listener (TCP 1716, UDP 1716) is measured.

## `docs/protocol.md`

Create it with one section, "KDE Connect (protocol 8)", that lists what Deskweave implements
in this task: the three identity shapes, the pair and ping packets, the ports, the limits and
time limits, with links to the KDE Connect spec. One table per packet. Later plans add the
`deskweave.*` packets here.

## Done when

- [ ] All files above exist, nothing else was added, and the dependency tables match.
- [ ] `aws-lc-rs`, `aws-lc-sys` and `cmake` are absent from `Cargo.lock` (test passes).
- [ ] Every unit, pairing, attack and discovery test above exists and passes on Linux and
      Intel macOS.
- [ ] Both stolen-certificate tests fail the handshake (not only the identity check). Say in
      the PR which log line proves it.
- [ ] The plan 01 tests still pass.
- [ ] `interop` passes on `ubuntu-26.04` against real `kdeconnectd`, all 12 steps.
- [ ] `lint`, `deny`, `linux`, `macos-intel` and `interop` are green; budgets pass and are in
      the PR body.
- [ ] `docs/protocol.md` exists as described.
- [ ] The PR body has the TwinDesk test mapping for the six TwinDesk test files listed above.
