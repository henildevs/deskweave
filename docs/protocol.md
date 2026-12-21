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
| `incomingCapabilities` | array of string | `["kdeconnect.ping"]` |
| `outgoingCapabilities` | array of string | `["kdeconnect.ping"]` |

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
