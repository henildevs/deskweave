# 03: Clipboard, text

> **Built.** Since [05c](05c-choice-per-device.md) each device has its own choice: `deskweave allow <device> clipboard` is in the
> place of `deskweave clipboard on`, and a device hears only of the packets that it may use. Since 23e it can be one way only.

## Goal

Copy text on one device, paste it on another: between Deskweave computers and to and from the
KDE Connect phone app, using KDE Connect's own clipboard packets so everything interoperates.

- Detect local clipboard changes **from the operating system's events**, on the daemon's single
  thread: X11 XFixes events, Wayland data-control `selection` events. macOS has no such event:
  there, and only there, a 500 ms check of the pasteboard's change counter runs while sync is on
  and at least one peer that takes clipboard is connected.
- On GNOME (whose compositor has no data-control protocol), use the X11 backend through
  XWayland: Mutter mirrors the Wayland clipboard to X11.
- Off by default. Skip password-manager and other concealed items by default.

**Not in this task:** images and files on the clipboard (plan 03b, together with payload
transfers), clipboard history and the offline queue (later), per-device settings.

## References

**KDE Connect** (protocol we speak):
- Spec `protocol.md` (kdeconnect-meta @ `4be26c318610e4e0c00670da031b965af78fe02e`),
  "Clipboard Plugin". Note: its `kdeconnect.clipboard.connect` example wrongly shows
  `"type": "kdeconnect.clipboard"`; the real type is `kdeconnect.clipboard.connect`.
- kdeconnect-kde @ `4c418e67385710f45ef548160e7c6b1755271dd2`: `plugins/clipboard/clipboardplugin.cpp`
  and `clipboardlistener.cpp` (when each packet is sent, the last-content cache that prevents
  loops, the `x-kde-passwordManagerHint` handling, the macOS 500 ms `changeCount` check in
  `clipboardlistener-macos.mm`).
- kdeconnect-android (1.37.x): `plugins/ClipboardPlugin/` applies incoming text automatically;
  outgoing text needs a user action on Android 10+ (or the READ_LOGS grant). Nothing for us to
  do about that; document it.

**GNOME behaviour:** Mutter `src/x11/meta-x11-selection.c`: Mutter owns the X11 `CLIPBOARD`
whenever a Wayland client takes the selection and imports X11 owners back, so an X11 client
under XWayland sees every copy.

**TwinDesk** @ `1004343`:
- Behaviour: `linux/clip.js`, `linux/x11clip.js`, `linux/wlclip.js`, `linux/ui-clipboard.js`,
  `mac-helper/Sources/macshare-helper/Pasteboard.swift` (250 ms change check), `shared/clipqueue.js`, `shared/eclip.js`.
- Tests to port: `shared/test/clipsync.js`, `shared/test/clippoll.js`,
  `shared/test/clipact.js`, `shared/test/x11clip.js`, `shared/test/wlclip.js`,
  `shared/test/mac-clipboard-queue.js`, `shared/test/mac-clipboard-repeat.js`,
  `shared/test/cliprecent.js`, `shared/test/clipqueue.js`, `shared/test/eclip.js`.
  Cases about images map to "n/a: images are plan 03b"; cases about history, the offline queue
  and the encrypted history map to "n/a: history and queue are not planned yet"; cases about
  Electron, Klipper or `wl-copy` subprocesses map to "n/a: Deskweave talks to the display
  server directly". Port every case about change detection, repeats, loops, size limits,
  sensitive items and what is sent when.
- Differences: TwinDesk polls (500 ms on Linux); Deskweave uses events on Linux and polls only on
  macOS. TwinDesk's own packets become KDE Connect's packets.

## Decisions for this task

| Topic | Decision |
|---|---|
| Wire | `kdeconnect.clipboard {content}` on each local change; `kdeconnect.clipboard.connect {content, timestamp}` once per new link |
| Loop guard | KDE Connect's: keep the last text sent or received; a local change equal to it is not sent |
| Text size | up to 262 144 bytes of UTF-8 (TwinDesk's cap); longer text is not sent, `debug` log |
| Linux X11 | `x11rb` with `xfixes`, connection fd in `AsyncFd`; we serve our own selection, with INCR for large transfers |
| Linux Wayland | `wayland-client` + `ext-data-control-v1` (from `wayland-protocols`, `staging`), falling back to `zwlr_data_control_manager_v1` v2 (`wayland-protocols-wlr`); display fd and data pipes in `AsyncFd` |
| GNOME | no data-control global → use the X11 backend on `DISPLAY` |
| macOS | `objc2-app-kit` `NSPasteboard`; 500 ms `changeCount` check (100 ms while another computer drives this Mac, 04c), only while sync is on and a clipboard peer is connected |
| Threads | none added; `arboard` and `wl-clipboard-rs` are not used because they start threads |
| Default | sync off; concealed items skipped |
| `unsafe` | allowed only in `clipboard/x11.rs`, `clipboard/wayland.rs` and `clipboard/macos.rs`, each block with `// SAFETY:` |

## Files

Create:

```
crates/deskweave/src/clipboard/mod.rs       the feature: settings, loop guard, packets, which backend
crates/deskweave/src/clipboard/x11.rs       X11 backend (also GNOME through XWayland)
crates/deskweave/src/clipboard/wayland.rs   Wayland data-control backend
crates/deskweave/src/clipboard/macos.rs     macOS NSPasteboard backend
crates/deskweave/tests/clipboard.rs         integration tests
scripts/clipboard-desktop-test.sh           two-display end-to-end test on Linux (Xvfb and sway)
```

Change: `crates/deskweave/Cargo.toml`, `src/lib.rs`, `src/daemon.rs`, `src/devices.rs` (store the
peer's capabilities), `src/link.rs` (capabilities from the encrypted identity), `src/packet.rs`
(our capability lists), `src/identity.rs` (config fields), `src/bin/deskweave.rs` (new command),
`crates/deskweave-core/src/ipc.rs`, `tests/deps.rs` (allow-list), `tests/common/mod.rs` (raw peer
helpers if needed), `scripts/interop-kdeconnect.sh`, `.github/workflows/ci.yml`,
`docs/protocol.md`. (`docs/architecture.md` is changed by the architect, not by you.)

## Dependencies

Target-specific, exactly:

| Crate | Version | Features | Target |
|---|---|---|---|
| `x11rb` | `=0.14.0` | `default-features = false`, features `xfixes` (pure-Rust connection; `allow-unsafe-code` dropped in PR #10 because it links libxcb) | Linux |
| `wayland-client` | `=0.31.15` | default | Linux |
| `wayland-protocols` | `=0.32.13` | `client`, `staging` | Linux |
| `wayland-protocols-wlr` | `=0.3.12` | `client` | Linux |
| `objc2` | `=0.6.5` | default | macOS |
| `objc2-foundation` | `=0.3.2` | `default-features = false`, features `std`, `NSString`, `NSArray` | macOS |
| `objc2-app-kit` | `=0.3.2` | `default-features = false`, features `std`, `NSPasteboard` | macOS |

Add all seven names to the allow-list in `tests/deps.rs` (the test reads target sections too:
extend its parser to `[target.'cfg(...)'.dependencies]` headers). If `x11rb` needs a feature not
listed to compile (for example `dl-libxcb`), stop and ask under Questions; do not add it.

## Settings and control

`config.json` gains, read like the other fields, never rewritten except by the command below:

```json
"clipboard": {"sync": false, "sendConcealed": false}
```

- New control command `clipboard` with `args` `{"sync": true|false}` and/or
  `{"sendConcealed": true|false}`: changes the setting live, writes `config.json` (atomic,
  `0600`, keeping every other field and unknown fields as they were), returns the new settings
  plus `"backend": "x11" | "wayland-ext" | "wayland-wlr" | "macos" | "none"` and, when `none`,
  `"reason"`. With no `args` it only returns them.
  Since 05b, one request may not turn something on and something else off (`BadArgs`).
- CLI: `deskweave clipboard` (prints `sync on|off, concealed items skipped|sent, backend <name>`),
  `deskweave clipboard on`, `deskweave clipboard off`.
- `status` gains `"clipboard": {"sync": ..., "backend": ...}`.
- When sync is off: send nothing, ignore incoming clipboard packets (`debug` log), keep no
  backend open, run no timer. Turning it on opens the backend; turning it off closes it.

## Capabilities

- Our encrypted identity always lists `kdeconnect.clipboard` and `kdeconnect.clipboard.connect`
  in both `incomingCapabilities` and `outgoingCapabilities` (whether sync is on or off, so a
  peer's view does not depend on when it connected).
- Store each peer's `incomingCapabilities` from its encrypted identity in the registry. Send
  clipboard packets only to **paired, connected** peers whose `incomingCapabilities` contains
  the packet type.

## Behaviour (`clipboard/mod.rs`)

A pure `Sync` state struct, unit-tested without any display:

- `last: Option<String>`: the last text sent or received.
- `on_local_change(text, concealed, now_ms) -> Option<Outgoing>`: returns nothing if sync is off,
  if `text == last`, if it is empty, if it is longer than 262 144 bytes, or if `concealed` and
  `sendConcealed` is false. Otherwise sets `last` and returns a `kdeconnect.clipboard` packet.
  Remembers `last_change_ms = now_ms` for the connect packet.
- `on_remote(content) -> Option<String>`: returns nothing if sync is off or `content == last`;
  otherwise sets `last` and returns the text to put on the local clipboard. (The local change
  event that writing causes then compares equal to `last`, which prevents the echo.)
- `on_remote_connect(content, timestamp)`: as `on_remote`, but ignored when `timestamp` is 0 or
  older than `last_change_ms` (KDE Connect's rule).
- `on_link(peer)`: if sync is on and `last` is set, returns a `kdeconnect.clipboard.connect`
  packet `{content: last, timestamp: last_change_ms}` for that peer only.

Incoming packets from unpaired devices are already dropped by the link layer.

Never log clipboard text. `debug` logs may say "clipboard: sent N bytes to <id>" only.

## Backends

A small trait-free interface, chosen at start or when sync is turned on:
`async fn next_change(&mut self) -> Change { text: Option<String>, concealed: bool }` and
`fn set_text(&mut self, text: &str)`. Choose in this order:

1. macOS → `macos`.
2. Linux with `WAYLAND_DISPLAY` set: connect; if the registry advertises `ext_data_control_manager_v1`
   use it, else `zwlr_data_control_manager_v1` (version 2 or later), else fall through to 3.
3. Linux with `DISPLAY` set → `x11` (this is the GNOME path).
4. Otherwise `none`, with `reason` `"no display"` or `"no clipboard protocol on this desktop and
   no X11 display"`. Log it once at `warn`.

**X11 (`x11.rs`)**, with `x11rb` on the connection's fd through `AsyncFd`:
- Create one 1x1 input-only window. `xfixes::select_selection_input` on `CLIPBOARD` with
  `SET_SELECTION_OWNER`. On `XFixesSelectionNotify` where the owner is not our window: convert
  `CLIPBOARD` to `UTF8_STRING` (fall back to `STRING`), read the property, handle `INCR` for large
  values, then delete the property. Also ask for `TARGETS`; if it contains
  `x-kde-passwordManagerHint`, convert that target and mark the change concealed when its value
  is `secret`.
- `set_text`: take `CLIPBOARD` ownership and answer `SelectionRequest` for `TARGETS`,
  `UTF8_STRING`, `STRING`, `text/plain;charset=utf-8`, `TEXT`; use `INCR` when the value exceeds
  the server's maximum request size; refuse other targets. On `SelectionClear`, drop the text.
- Text in `STRING` is Latin-1: decode it as such.

**Wayland (`wayland.rs`)**, with `wayland-client` on the display fd (`prepare_read` + `AsyncFd`):
- Bind the data-control manager and the first `wl_seat`; get a data device.
- On `selection(offer)`: if the offer lists `x-kde-passwordManagerHint`, read it and treat `secret`
  as concealed. Then receive `text/plain;charset=utf-8` (else `UTF8_STRING`, else `text/plain`)
  through a pipe whose read end is an `AsyncFd`, up to the size cap plus one byte.
- `set_text`: create a source offering `text/plain;charset=utf-8`, `UTF8_STRING`,
  `text/plain`; on `send(mime, fd)` write the text to the fd without blocking the runtime
  (non-blocking fd through `AsyncFd`, close when done); on `cancelled`, destroy the source.
- Ignore the `primary_selection` events.

**macOS (`macos.rs`)**, with `objc2-app-kit`:
- `NSPasteboard::generalPasteboard`. A 500 ms `tokio::time::interval` with
  `MissedTickBehavior::Delay`, **running only while sync is on and at least one paired,
  connected peer lists `kdeconnect.clipboard` in its `incomingCapabilities`** (start it when that
  becomes true, stop it when it becomes false). On a changed `changeCount`, read
  `NSPasteboardTypeString`. Concealed if the types include `org.nspasteboard.ConcealedType`,
  `org.nspasteboard.TransientType` or `org.nspasteboard.AutoGeneratedType`. Skip items whose
  types include `com.apple.is-remote-clipboard` (Universal Clipboard from another Apple device),
  `debug` log.
- `set_text`: `clearContents` then `setString:forType:` with `NSPasteboardTypeString`; remember
  the new `changeCount` so it is not read back as a local change.

## Tests

**Unit (`clipboard/mod.rs`):** every rule of the `Sync` struct above as its own test: off sends
nothing; equal to `last` not sent; remote write does not echo; concealed skipped unless allowed;
size cap (262 144 bytes sent, 262 145 not; multi-byte characters counted in bytes); empty text not
sent; `.connect` with timestamp 0 ignored; `.connect` older than the last local change ignored;
`on_link` sends `.connect` only when sync is on and `last` is set. Plus: capability filtering
(peer without `kdeconnect.clipboard` in `incomingCapabilities` gets nothing).

**Unit (`x11.rs`, `wayland.rs`, `macos.rs`):** pure helpers only (Latin-1 decode, MIME choice
order, concealed detection from a type list).

**Integration (`tests/clipboard.rs`)**, using the raw test peer from `tests/common` (paired with the
daemon) so no second display is needed:
1. `clipboard` command and CLI: default off; `on` writes `config.json` keeping other fields;
   `off` again; values survive a restart.
2. Incoming: with sync on, the raw peer sends `kdeconnect.clipboard {content: "héllo"}`; the
   system clipboard then holds `héllo` (read it with the platform tool: `xclip -o -selection
   clipboard` on X11, `wl-paste -n` on Wayland, `pbpaste` on macOS).
3. Outgoing: set the clipboard with the platform tool (`xclip -selection clipboard`, `wl-copy`,
   `pbcopy`); the raw peer receives `kdeconnect.clipboard` with exactly that text within 2 s, and
   receives it **once**.
4. No echo: after test 2, the raw peer receives nothing within 1 s.
5. Off: with sync off, incoming does not change the clipboard and local copies are not sent.
6. Concealed: copy with the hint set (`xclip -t x-kde-passwordManagerHint` alongside the text on
   X11; `wl-copy` cannot set two types, so on Wayland use the daemon's own unit tests; on macOS
   use `osascript` to set a pasteboard item with `org.nspasteboard.ConcealedType`); nothing is sent.
   Then `sendConcealed: true` sends it.
7. `.connect`: copy something with sync on, then a new raw peer connects and pairs; it receives
   `kdeconnect.clipboard.connect` with that text and a non-zero timestamp.
8. Large: a 200 000-byte text round-trips both ways (exercises X11 INCR).
Run the X11 variant under `xvfb-run -a`, the Wayland variant under a headless sway
(`WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 sway` with a minimal config), the macOS variant
on the runner's own pasteboard. Gate them with `DESKWEAVE_TEST_CLIPBOARD=x11|wayland|macos`, set
by CI; without it each test prints `skipped` and passes.

**`scripts/clipboard-desktop-test.sh`** (Linux CI): two daemons A and B on two separate displays
(two Xvfb servers; then two headless sways), paired over loopback with sync on: copy on A's
display, paste on B's; copy on B's, paste on A's; no echo loop (the text on each side stays the
same and no further packets flow for 2 s, checked from the daemons' `debug` logs).

**Interop (`scripts/interop-kdeconnect.sh`)**, add steps after the existing ones:
14. Run `kdeconnectd` under its own Xvfb display (`QT_QPA_PLATFORM=xcb`) and our daemon on another
    display, paired, clipboard sync on (and KDE's clipboard plugin on, its default). Copy text on
    KDE's display: it appears on ours. Copy on ours: it appears on KDE's.
If KDE's daemon needs restarting with `xcb` for this, do it in the script and say so in the PR.

**Android interop:** no change in this task (the app needs a user action to send its clipboard on
Android 10+). Write a "Phone clipboard" section into `docs/protocol.md` instead: incoming text is
applied by the app automatically; outgoing needs the app's "Send clipboard" action, or
`adb shell pm grant org.kde.kdeconnect_tp android.permission.READ_LOGS` for automatic sending.

## CI changes

- `linux` job: install `xvfb`, `xclip`, `sway`, `wl-clipboard`; run `tests/clipboard.rs` twice,
  with `DESKWEAVE_TEST_CLIPBOARD=x11` under `xvfb-run -a` and with `DESKWEAVE_TEST_CLIPBOARD=wayland`
  inside a headless sway; then `scripts/clipboard-desktop-test.sh`.
- `macos-intel` job: run `tests/clipboard.rs` with `DESKWEAVE_TEST_CLIPBOARD=macos`.
- `interop` job: add `xvfb` and `xclip` to its packages (cached as in plan 02b).
- Cache the new apt packages the same way as `interop`'s.

## Budgets

Unchanged limits. The budget run keeps clipboard sync **off** (the default), so idle stays 0 timers
and 0 ms. Add one more measured line to `scripts/budget.sh`: "RSS with clipboard sync on, no peers"
on Linux under `xvfb-run` (limit: the same 6 MiB), to show an open backend costs little. On macOS,
with sync on and no peer, the 500 ms check must not be running: assert the CPU line stays ≤ 20 ms.

## Done when

- [ ] Files and dependencies match the plan; no thread added (budget thread count still 1 on
      Linux, also with sync on under Xvfb).
- [ ] Every unit and integration test exists and passes on Linux (X11 and Wayland) and Intel macOS.
- [ ] `clipboard-desktop-test.sh` passes on X11 and Wayland in CI.
- [ ] Interop step 14 passes against real `kdeconnectd`.
- [ ] `docs/protocol.md` has the clipboard packets and the phone section.
- [ ] Budgets pass; the new "sync on" line is in the PR body.
- [ ] The PR body has the TwinDesk test mapping for all ten test files listed.
