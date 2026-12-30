# 03b: Clipboard images, and payload transfers

> **Built.** Since [05c](05c-choice-per-device.md) images come with `deskweave allow <device> clipboard`, and
> `deskweave deny <device> clipboard-images` leaves the text. There is no `deskweave clipboard images on|off` any more.

## Goal

Copy a picture on one computer, paste it on another, between Deskweave computers and with KDE
Connect desktops, using KDE Connect's own mechanism:

- **Payload transfers**: KDE Connect's way to send bytes that do not fit in a packet: a packet
  announces `payloadSize` and `payloadTransferInfo.port`, and the receiver opens a separate,
  **pinned** TLS connection to fetch exactly that many bytes. Build it once here, as a small
  module that plan 07 (files) reuses unchanged.
- **`kdeconnect.clipboard.file`**: a clipboard image sent as a PNG payload.

Images are a separate switch, **off by default**, on top of clipboard sync (TwinDesk does the
same).

**Not in this task:** copied *files* on the clipboard (KDE Connect also sends the first copied file
URL through `kdeconnect.clipboard.file`; we ignore incoming non-image ones for now and send only
images), file sharing (plan 07), history.

## References

**KDE Connect** @ kdeconnect-kde `4c418e67385710f45ef548160e7c6b1755271dd2` (or newer only for
the files below; record the commit you read):
- `plugins/clipboard/clipboardplugin.cpp`, `clipboardlistener.cpp`: `kdeconnect.clipboard.file`
  (added upstream in commit 847ab700), when it is sent (only if the peer lists it in
  `incomingCapabilities`), the `maxClipboardFileSizeMB` limit (default 50), image re-encoded to PNG
  and named `<milliseconds>.png`, the receiver saving to a temporary folder.
- `core/backends/lan/` payload code: `compositeuploadjob.cpp`, `uploadjob.cpp`,
  `landevicelink.cpp` (`payloadTransferInfo`), and the download side (`core/filetransferjob.cpp`,
  `core/backends/lan/` socket setup). Confirm and write down in `docs/protocol.md`: which side is
  TLS server and which is TLS client for the payload connection (expected: the sender listens on
  the first free TCP port in 1739-1764 and is the TLS **server**; the receiver connects and is the
  TLS **client**), that both sides check the paired certificate, that the sender writes exactly
  `payloadSize` bytes and closes, and the sender's wait time before giving up (expected 30 s).
  If the code says otherwise, follow the code and say so under Deviations.
- Spec `protocol.md` (kdeconnect-meta @ `4be26c318610e4e0c00670da031b965af78fe02e`): the packet
  fields `payloadSize` and `payloadTransferInfo`.

**TwinDesk** @ `1004343`:
- Behaviour: `shared/clipimage.js` (images up to 10 MB, off by default), `linux/clip.js` image path,
  `mac-helper/Sources/macshare-helper/Pasteboard.swift` (PNG and TIFF on macOS).
- Tests to port: `shared/test/clipimage.js`, `shared/test/imgsize.js`. Cases about TwinDesk's 256 KB
  base64 parts map to "n/a: Deskweave sends images as one payload".

## Decisions for this task

| Topic | Decision |
|---|---|
| Transport | KDE Connect payload transfer, exactly as KDE Connect does it |
| Ports | sender listens on the first free TCP port in 1739-1764; `DESKWEAVE_PAYLOAD_PORT_MIN`/`_MAX` override in test mode only |
| TLS | the same `PeerCertVerifier` as links, plus: the certificate on a payload connection must be **byte-for-byte the certificate of the link** the packet came on; anything else is closed |
| Image format | PNG bytes passed through unchanged; no image decoding crate. On macOS convert TIFF to PNG with AppKit when the pasteboard has no PNG |
| Size | images up to `clipboard.maxImageMB` (default 10) |
| Loop guard | SHA-256 of the last image sent or received, alongside the text guard |
| Default | `clipboard.images: false` |
| Threads | none added: listeners and transfers are tokio tasks on the daemon thread |

## Files

Create:

```
crates/deskweave/src/payload.rs          payload send (listen, serve, time out) and receive (connect, read, verify)
crates/deskweave/tests/payload.rs        payload integration and attack tests
crates/deskweave/tests/fixtures/tiny.png the 98-byte test image below
```

Change: `src/clipboard/mod.rs`, `src/clipboard/x11.rs`, `src/clipboard/wayland.rs`,
`src/clipboard/macos.rs`, `src/packet.rs` (capability and payload fields), `src/link.rs` (hand
payload packets to the receiver with the link's certificate and peer IP), `src/daemon.rs`,
`src/identity.rs` (config fields), `src/bin/deskweave.rs`, `crates/deskweave-core/src/ipc.rs`,
`crates/deskweave/Cargo.toml` (only the `objc2-app-kit` features below), `tests/clipboard.rs`,
`scripts/clipboard-desktop-test.sh`, `scripts/interop-kdeconnect.sh`, `.github/workflows/ci.yml`,
`docs/protocol.md`.

## Dependencies

No new crates. On macOS add exactly these features to `objc2-app-kit`: `NSBitmapImageRep`,
`NSImageRep`; and to `objc2-foundation`: `NSData`, `NSDictionary`. If anything else is needed to
convert TIFF to PNG, stop and ask under Questions.

## Payload transfers (`payload.rs`)

**Packet fields:** a packet with a payload has top-level `"payloadSize": <bytes>` and
`"payloadTransferInfo": {"port": <port>}` next to `id`, `type`, `body`. `packet.rs` reads and
writes both (as optional fields).

**Sending** `async fn offer(link, packet, bytes: Rc<[u8]>) -> Result<(), PayloadError>`:
1. Bind a TCP listener on the first free port in 1739-1764 (IPv4 `0.0.0.0`). None free: give up,
   `warn` log, send nothing.
2. Send the packet with `payloadSize = bytes.len()` and `payloadTransferInfo.port` on the link.
3. Accept **one** connection within 30 s; only from the link's peer IP (others: close, `debug`).
   Then TLS **server** handshake (5 s limit) using our certificate, requiring a client certificate,
   checking the handshake signature (`PeerCertVerifier`), then require the client certificate to
   equal the link's certificate byte for byte.
4. Write exactly `bytes.len()` bytes, flush, shut down, close the listener.
5. Any failure or the 30 s timeout: close the listener, `debug` log. Never more than 4 offers open at
   once per daemon; a fifth waits for its turn, unless something newer is copied.

**Receiving** `async fn fetch(link_peer_ip, link_cert, packet) -> Result<Vec<u8>, PayloadError>`:
1. Refuse when `payloadSize` is missing, zero, or larger than the caller's limit; refuse a port
   outside 1739-1764 (unless test mode).
2. TCP connect to `link_peer_ip:port` (5 s), TLS **client** handshake (5 s) presenting our
   certificate, checking the signature, then require the server certificate to equal the link's
   certificate byte for byte.
3. Read exactly `payloadSize` bytes within 30 s (as one overall limit). Fewer bytes before the
   stream ends, or a stall: error. More bytes than `payloadSize`: stop reading at `payloadSize`
   and close (do not trust the rest).

Unit-test the field parsing. The rest is covered by `tests/payload.rs`.

## Clipboard images

Settings: `config.json` `"clipboard"` gains `"images": false` and `"maxImageMB": 10`. The `clipboard`
control command and CLI accept `{"images": true|false}`; CLI `deskweave clipboard images on|off`.
`status` and `deskweave clipboard` show the images setting.

Capability: our encrypted identity also lists `kdeconnect.clipboard.file` in both capability
lists. Send it only to paired, connected peers whose `incomingCapabilities` has it.

**Detecting a local image.** The backends report `Change { text, image_png: Option<Vec<u8>>,
concealed }`:
- X11: if `TARGETS` lists `image/png` and **no text target** is offered, convert `image/png`
  (INCR as for text).
- Wayland: if the offer lists `image/png` and no text type, receive `image/png`.
- macOS: if the pasteboard has `public.png` use it; else if it has `public.tiff`, convert to PNG
  with `NSBitmapImageRep`; only when it has no string type.
- Text wins when both are offered (a copy from a browser often offers both; sending the text is the
  expected result).

**Sending.** With sync and images on: if the PNG is within the size limit and its SHA-256 differs
from the last image guard, set the guard and send `kdeconnect.clipboard.file
{"filename": "<milliseconds>.png"}` with the PNG as payload to each eligible peer.

**Receiving.** With sync and images on: on `kdeconnect.clipboard.file`, if `filename` ends in
`.png` (case-insensitive), fetch the payload (limit `maxImageMB`), check it starts with the PNG
signature `89 50 4E 47 0D 0A 1A 0A`, set the image guard, and put it on the clipboard as
`image/png` (macOS: `public.png`). Any other filename: ignore, `debug` log ("clipboard: ignored
non-image clipboard file"). With images off: ignore without fetching.

Never log image contents or file names; byte counts are fine.

## Test image

Save this as `crates/deskweave/tests/fixtures/tiny.png` (98 bytes, SHA-256
`aef2b5ffc5462d700e5e2bd2cbc47c8ee88bd632eb0915864f06e541368db54b`; decode the base64 and check the
hash in a test):

```
iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAIAAAAmkwkpAAAAKUlEQVR42g3HMQEAAAzCMIRVGHIqAoFbviSR2LiYIFgcn0ptXT+T2bl52WMVQeoblakAAAAASUVORK5CYII=
```

## Tests

**`tests/payload.rs`** (two daemons and the raw test peer on loopback, test mode on):
1. A raw paired peer offers a 1 MiB random payload with a real packet; the daemon fetches it and its
   SHA-256 matches (use a tiny control command or the clipboard path with a PNG-signed buffer).
2. The daemon offers a payload (clipboard image from test 1 of `tests/clipboard.rs`); the raw peer
   fetches it with the right certificate: bytes match.
3. **Wrong certificate on fetch:** the raw peer connects to the daemon's payload port with a
   different valid certificate: handshake or certificate check fails; no bytes are sent.
4. **Stolen certificate:** the raw peer presents the paired certificate with an unrelated key: fails
   (signature check), as in plan 02's attacks.
5. **Wrong source IP:** skip on loopback if not testable; if not testable, say so in the PR.
6. **Short payload:** the raw sender closes after half the bytes: the daemon's fetch errors and
   the clipboard is unchanged.
7. **Oversized declaration:** `payloadSize` over the limit: not fetched at all.
8. **Timeout:** an offer nobody fetches closes its listener after 30 s (set
   `DESKWEAVE_PAYLOAD_TIMEOUT_MS=500` in test mode for this test).
9. **Five offers at once:** the fifth waits for its turn.
10. **Port outside range:** refused in normal mode.

**`tests/clipboard.rs` additions** (same gating as plan 03, per platform):
1. Images off (default): copying `tiny.png` sends nothing; an incoming `kdeconnect.clipboard.file`
   is not fetched.
2. Images on: copying `tiny.png` (X11: `xclip -selection clipboard -t image/png -i`; Wayland:
   `wl-copy -t image/png < tiny.png`; macOS: `osascript` to set PNG data, or a 10-line Swift
   helper run with `swift`) sends one `kdeconnect.clipboard.file` with a `.png` name; the raw peer
   fetches exactly the fixture bytes.
3. Incoming image: the raw peer offers `tiny.png`; the clipboard then holds exactly those bytes
   as `image/png` (X11: `xclip -o -t image/png`; Wayland: `wl-paste -t image/png`; macOS:
   `osascript -e 'the clipboard as «class PNGf»'`).
4. No echo for images.
5. Text wins: offering both text and an image sends only the text.
6. Non-PNG incoming file names are ignored (not fetched).
7. macOS only: a TIFF on the pasteboard is sent as a valid PNG (starts with the PNG signature).

**`scripts/clipboard-desktop-test.sh`:** add an image round trip on X11 and Wayland (copy
`tiny.png` on A's display, the same bytes come out on B's, and back).

**Interop (`scripts/interop-kdeconnect.sh`)** add step 15: with images on, copy `tiny.png` on KDE's
display (`xclip -t image/png`): our display then has the same PNG bytes. Copy `tiny.png` on ours:
KDE's display then offers a file URL to a `.png` (KDE saves received images to a temporary folder
and puts the file URL on the clipboard); check `xclip -o -t text/uri-list` on KDE's display ends in
`.png` and that file's bytes equal the fixture.

## Budgets

Unchanged. Idle stays 0 timers (no payload listener exists unless an offer is open). Add to the
PR body the peak RSS of the daemon during test 1 of `tests/payload.rs` (1 MiB payload), measured
on Linux with `/proc/<pid>/status` `VmHWM`, for information only.

## Done when

- [ ] `payload.rs` implements both sides as above, with no thread added.
- [ ] Every payload test and clipboard image test passes on Linux (X11, Wayland) and Intel macOS;
      the attack tests prove a wrong or stolen certificate gets no bytes.
- [ ] `docs/protocol.md` documents payload transfers (which side is TLS server, timeouts, ports) as
      confirmed in KDE Connect's code, and `kdeconnect.clipboard.file`.
- [ ] Interop step 15 passes against real `kdeconnectd`.
- [ ] Budgets pass; the peak RSS line is in the PR body.
- [ ] The PR body has the TwinDesk test mapping for the two TwinDesk test files.
