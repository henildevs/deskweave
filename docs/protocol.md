# Deskweave Protocol Reference

## KDE Connect (protocol 8)

Deskweave speaks [KDE Connect protocol version 8](https://invent.kde.org/network/kdeconnect-meta/-/blob/4be26c318610e4e0c00670da031b965af78fe02e/protocol.md)
(reference implementation: [kdeconnect-kde](https://invent.kde.org/network/kdeconnect-kde/-/tree/4c418e67385710f45ef548160e7c6b1755271dd2)).
Peers announcing protocol version below 8 are ignored.

All packets are UTF-8 JSON objects terminated by `\n`:

```json
{"id": 1797865371123, "type": "kdeconnect.ping", "body": {}}
```

| Field | Type | Notes |
|---|---|---|
| `id` | integer | Milliseconds since the Unix epoch when sent |
| `type` | string | Packet type (for example `kdeconnect.identity`, `kdeconnect.pair`, `kdeconnect.ping`) |
| `body` | object | Packet-specific fields; non-object `body` is rejected |

Extra top-level fields (such as future payload fields) are ignored on decode.

### Transport, ports, and TLS

| Setting | Value |
|---|---|
| UDP discovery port | `1716` (IPv4 broadcast to `255.255.255.255:1716`, `SO_REUSEADDR`, `SO_REUSEPORT`, `SO_BROADCAST`) |
| TCP listener port | First free port in `1716–1764` on `0.0.0.0` |
| TLS library | `rustls` 0.23 with the `ring` provider (TLS 1.3 and TLS 1.2) |
| Device key / cert | ECDSA P-384, self-signed, `CN=<deviceId>, O=KDE, OU=KDE Connect`, no basic-constraints extension |
| Validity | `notBefore`: creation − 365 days; `notAfter`: creation + 3650 days; random 160-bit serial (top bit cleared) |
| TLS roles | Initiator (TCP client) acts as TLS server; acceptor (TCP server) acts as TLS client |
| Verification | Handshake signatures verified via `ring`; peer cert CN must be a valid device ID and match identity packet; paired devices pinned by full DER equality |
| TCP options | `TCP_NODELAY`; keepalive 30 s idle / 10 s interval / 3 retries; `TCP_USER_TIMEOUT` 60 s on Linux |

### Identity packets (`kdeconnect.identity`)

Device IDs match `^[a-zA-Z0-9_-]{32,38}$` (newly generated IDs are 32 lowercase hex characters).
Device names strip `"',;:.!?()[]<>`, truncate to 32 Unicode scalar values, and trim whitespace.

#### UDP announcement

| Body field | Type | Notes |
|---|---|---|
| `deviceId` | string | Valid device ID |
| `deviceName` | string | Sanitized name |
| `protocolVersion` | integer | `8` (missing counts as `0`) |
| `tcpPort` | integer | Listening TCP port (`1716–1764` outside test mode) |

#### Plain-text connection identity

Sent by the side that opened the TCP connection, before TLS.

| Body field | Type | Notes |
|---|---|---|
| `deviceId` | string | Valid device ID |
| `deviceName` | string | Must be non-empty after sanitizing |
| `protocolVersion` | integer | `8` (missing counts as `0`) |
| `targetDeviceId` | string | Optional; included only when target is known |
| `targetProtocolVersion` | integer | Optional; included only when target is known |

#### Encrypted identity

Sent by both sides immediately after the TLS handshake completes.

| Body field | Type | Notes |
|---|---|---|
| `deviceId` | string | Must match certificate CN and any pre-TLS `deviceId` |
| `deviceName` | string | Must be non-empty after sanitizing |
| `deviceType` | string | Always `"desktop"` from Deskweave in this milestone |
| `protocolVersion` | integer | Must match any pre-TLS `protocolVersion` |
| `incomingCapabilities` | array of string | `["kdeconnect.ping", "kdeconnect.clipboard", "kdeconnect.clipboard.connect"]` |
| `outgoingCapabilities` | array of string | `["kdeconnect.ping", "kdeconnect.clipboard", "kdeconnect.clipboard.connect"]` |

### Pairing packet (`kdeconnect.pair`)

| Body field | Type | Notes |
|---|---|---|
| `pair` | boolean | `true` to request or accept, `false` to reject, cancel, or unpair |
| `timestamp` | integer | Seconds since Unix epoch; present on pairing requests, omitted on accept/reject/unpair |

Verification code: compare both devices' `SubjectPublicKeyInfo` DER bytes lexicographically,
compute SHA-256 of `greater || lesser || decimal_ascii(timestamp)`, take the first 8 hex
characters in uppercase.

### Ping packet (`kdeconnect.ping`)

Accepted only from paired devices.

| Body field | Type | Notes |
|---|---|---|
| `message` | string | Optional text (never logged) |

### Clipboard packets

Accepted only from paired devices. Ignored while clipboard sync is off (the default).
Clipboard text is **never** logged; `debug` logs record only byte counts and device IDs.

Both `kdeconnect.clipboard` and `kdeconnect.clipboard.connect` are always advertised in
`incomingCapabilities` and `outgoingCapabilities` of our encrypted identity, regardless of
whether sync is currently enabled.

#### `kdeconnect.clipboard`

Sent on each local clipboard change when sync is on.

| Body field | Type | Notes |
|---|---|---|
| `content` | string | UTF-8 text, up to `262 144` bytes; longer text is not sent |

#### `kdeconnect.clipboard.connect`

Sent once per newly connected or newly paired capable peer when sync is on and a last text is set.
(Note: the upstream KDE Connect `protocol.md` example mistakenly writes `"type": "kdeconnect.clipboard"`;
the real packet type on the wire is `kdeconnect.clipboard.connect`.)

| Body field | Type | Notes |
|---|---|---|
| `content` | string | UTF-8 text |
| `timestamp` | integer | Milliseconds since the Unix epoch of the last local change; ignored on receive when `0` or older than our last local change |

#### Concealed items and loop prevention

- Deskweave remembers the last text sent or received; a local change equal to it is not sent (preventing echo loops).
- Empty text is not sent.
- Concealed items are skipped by default (`"clipboard": {"sync": false, "sendConcealed": false}` in `config.json`):
  - Linux (X11 and Wayland): `x-kde-passwordManagerHint` with value `secret`.
  - macOS: `org.nspasteboard.ConcealedType`, `org.nspasteboard.TransientType`, or `org.nspasteboard.AutoGeneratedType`. Items carrying `com.apple.is-remote-clipboard` (Universal Clipboard) are always skipped.

#### Phone clipboard

On Android 10+ the stock KDE Connect app applies incoming clipboard text automatically, but
Android restricts background clipboard reads: outgoing text from the phone requires using the
app's "Send clipboard" action, or granting the permission below for automatic sending:

```sh
adb shell pm grant org.kde.kdeconnect_tp android.permission.READ_LOGS
```

### Limits and timeouts

| Limit | Value |
|---|---|
| Max identity packet length | `8 192` bytes |
| Max post-TLS packet length | `1 048 576` bytes (1 MiB) |
| TCP connect timeout | `5 s` |
| TLS handshake timeout | `5 s` |
| Identity read timeout (plain-text and encrypted) | `1 s` |
| Pairing request timeout | `30 s` |
| Max pairing clock skew | `1 800 s` (30 minutes) |
| Per-key rate limit (UDP IP, TCP IP, device ID) | 1 per `500 ms`, max `1 024` tracked keys |
| Pairing failure lockout | `5` failures per IP in `10 min`, max `1 024` tracked IPs |
| Max simultaneous unpaired links | `42` |

## Discovery

Deskweave discovers peers over UDP broadcast and mDNS on the daemon's single thread.

### UDP announce targets

When `DESKWEAVE_DISCOVERY_TARGETS` is not set, announcements are sent to the following
deduplicated list in order:

1. `255.255.255.255:1716`.
2. The directed broadcast address (port `1716`) of each real, non-loopback IPv4 adapter
   (private RFC 1918 ranges first, then usable link-local `169.254.1.0–169.254.254.255`),
   excluding virtual, container, VM, and VPN adapter names (`docker`, `vethernet`, `virbr`,
   `vmnet`, `virtualbox`, `vbox`, `tailscale`, `wsl`, `hyper-v`, and prefixes `br-`, `veth`,
   `zt`, `utun`, `tun`, `tap`). Adapters with prefix `/31` or `/32` are kept in the address
   list but skipped for broadcast.
3. Entries from `announceTo` in `config.json` (`"ip"` defaults to port `1716`, or `"ip:port"`).
   Invalid entries are warned once at startup and skipped.

When `DESKWEAVE_DISCOVERY_TARGETS` is set (even empty), it replaces this entire list.
Announcements are sent at startup, on `deskweave refresh`, and after a network change.

### mDNS (`_kdeconnect._udp.local`)

Enabled by default (`"mdns": true` in `config.json`). Uses a single UDP socket bound to
`0.0.0.0:5353` (overridden by `DESKWEAVE_MDNS_PORT`) with `SO_REUSEADDR`, `SO_REUSEPORT`,
multicast TTL `255`, multicast loopback enabled, joined to `224.0.0.251` on each counted adapter.

Published records (TTL `120` s; cache-flush bit set on SRV, TXT, and A):

| Type | Name | Value |
|---|---|---|
| `PTR` | `_kdeconnect._udp.local` | `<deviceId>._kdeconnect._udp.local` |
| `SRV` | `<deviceId>._kdeconnect._udp.local` | priority `0`, weight `0`, port = TCP port, target `<deviceId>.local` |
| `TXT` | `<deviceId>._kdeconnect._udp.local` | `id=<deviceId>`, `name=<deviceName>`, `type=desktop`, `protocol=8` |
| `A` | `<deviceId>.local` | one record per counted adapter IPv4 address |

At startup and after each network change, Deskweave sends one `PTR _kdeconnect._udp.local`
query and two unasked responses 1 s apart. On shutdown it sends one response with TTL `0`
(goodbye) before removing the control socket. Queries for `_kdeconnect._udp.local` or for our
SRV, TXT, or A names are answered with the full record set to `224.0.0.251:<port>`. Discovered
peers with `protocol >= 8` undergo the same checks as UDP announcements before connecting over
TCP.

### Network changes

No polling is used. Linux watches `NETLINK_ROUTE` (`RTMGRP_LINK | RTMGRP_IPV4_IFADDR |
RTMGRP_IPV4_ROUTE`) and macOS watches `PF_ROUTE`, both via `tokio::io::unix::AsyncFd`. After
an event, the daemon waits until 2 s pass with no further events (each event resets the 2 s
timer; no timer exists while idle). If the set of `(ip, broadcast)` adapter pairs changed, it
re-announces on UDP, rejoins multicast on new adapters, and repeats mDNS startup announce and
browse.
