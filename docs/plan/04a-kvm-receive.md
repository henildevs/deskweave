# 04a: Mouse and keyboard, receiving side and the wire

> **Built.** Nothing of Lan Mouse is in Weave any more: 04c, [04f](04f-own-driven.md) and [04g](04g-own-capture-everywhere.md)
> put our own code in its place (`virtual_input.rs`, `remote_desktop.rs`, `macos.rs`). The place where the pointer comes in counts
> on Wayland and on a Mac, too. The switch is `deskweave allow <device> be-controlled` (05c).

## Goal

Milestone 04 (one mouse and keyboard across computers) is split into 04a to 04g. The first three:
- **04a (this plan):** the wire between computers and the **receiving** side: a paired computer
  sends pointer motion, buttons, keys and scrolling; this computer injects them. Release
  everything when a session ends or a link drops.
- **04b:** capturing on Linux (X11 barriers, InputCapture portal, layer-shell), screen layout, edge
  crossing, hotkeys, emergency return.
- **04c:** macOS capture (on its own run-loop thread), cursor hiding, permissions and signing.

After 04a, a test peer (and later a real sender) can drive this computer's pointer and keyboard.

Also in this plan, from the review of PR #12: the CLI's timeout message.

## References

- **Lan Mouse** @ `e2b0f9b423b23bf9e9603422eda9872f4dd577ee` (github.com/feschber/lan-mouse,
  GPL-3.0-or-later): `input-emulation/src/` (`libei.rs`: RemoteDesktop portal with
  `PersistMode::ExplicitlyRevoked` restore token; `wlroots.rs`: virtual pointer and keyboard;
  `macos.rs`), `input-event/src/` (event model, scancodes), `src/main.rs` (how it runs on
  `current_thread` + `LocalSet`).
- **TwinDesk** @ `1004343`: `native/tdfast/src/wire.rs`, `native/tdfast/src/lane.rs`, `docs/protocol.md`
  (input lane: running motion totals per route, re-sent moves, numbered and fenced events, 64-slot
  replay window), `linux/remote-input.js`, `linux/kvm.js` (`releaseAll` on disconnect),
  `linux-helper/src/inject.c` (XTest injection), `linux-helper/src/keys.c`.
- Tests to port: `shared/test/inputlane.js`, `shared/test/inputlane-protocol.js`,
  `shared/test/inputlane-kvm.js`, `shared/test/tdfast-interop.js`, `native/tdfast/tests/vectors.rs`,
  `shared/test/wheelscale.js`, `shared/test/linux-remote-input-mods.js`,
  `shared/test/linux-input-stale.js`, `shared/test/kvm-silence-home.js`. Map TwinDesk's own
  vectors (`shared/test/inputlane-vectors.json`) to "n/a: Deskweave's lane format differs (binary
  events, keys from the TLS exporter); new vectors below". Port every behaviour case: motion
  totals, duplicates and re-sends, ordering and fences, replay window, stale sessions, releasing
  keys and buttons.
- Differences from TwinDesk: binary events instead of JSON; lane keys from the TLS exporter
  instead of a key in `welcome`; KDE Connect packets for session control.

## Decisions for this task

| Topic | Decision |
|---|---|
| Session control | `deskweave.kvm.*` packets over the existing TLS link |
| Hot path | the UDP **input lane** below, one socket per daemon |
| Lane keys | TLS exporter of the link, never sent in a packet |
| Linux X11 injection | our own, `x11rb` XTest (pure Rust, as in plan 03) |
| Linux Wayland injection | Lan Mouse's `input-emulation` crate, pinned git rev, only `wlroots`, `libei`, `remote_desktop_portal` |
| macOS injection | Lan Mouse's `input-emulation` macOS backend (`CGEventPost`); works only once the app has the Accessibility permission (04c handles permission UX) |
| Default | receiving is **off**: `"kvm": {"receive": false}` |
| Threads | none added on Linux (budget run proves it with receiving on under Xvfb); see `docs/architecture.md` for macOS |

**Changed in the PR #14 review.** Where this differs from the first version of this plan:
- moves are numbered, and moves and events name what was sent before them (TwinDesk's `mn` and
  `es`); a gap in the events is filled by TLS instead of being skipped after 100 ms;
- routes only go up on a link; TLS 1.2 links have no lane;
- any packet from the sender counts against the 3 s silence, not only moves and events;
- after 2 s of silence, when the sender has gone home, the next packet ends the session first, so nothing is typed late, also
  when the silence was here: the computer slept, or the service waited for a display that stood still (#234 did not count
  that, but no PING is answered then either). Up to that time a held key stays down;
- the backend opens in the background, and X11 is no fallback inside a Wayland session;
- `remote_desktop_portal` is not needed, `libei` is enough;
- memory: a strict 1 MiB for what the daemon allocates itself (`RssAnon`), and 7.5 MiB total as a
  backstop. The portal code adds about 1 MiB of code pages, which the system can drop at any time.

## Wire: session packets (TLS)

All only from **paired** devices and only while `kvm.receive` is on; otherwise drop with a `debug`
log. Our encrypted identity lists `deskweave.kvm.enter`, `deskweave.kvm.leave`,
`deskweave.kvm.events` and `deskweave.kvm.move` in both capability lists.

| Packet | Body | Meaning |
|---|---|---|
| `deskweave.kvm.enter` | `{"route": u32, "edge": "left"|"right"|"top"|"bottom", "position": 0.0..1.0, "lanePort": u16}` | the sender's pointer enters this screen at that edge, at that fraction along it; motion for `route` follows. `lanePort` is the **sender's** lane UDP port |
| `deskweave.kvm.leave` | `{"route": u32}` | the session ends: release everything pressed for that route |
| `deskweave.kvm.events` | `{"route": u32, "events": [Event...]}` | the same events as the lane's EVENTS (JSON form below), sent on TLS too for reliability |
| `deskweave.kvm.move` | `{"route": u32, "moveSeq": u32, "dx": f64, "dy": f64}` | running totals, used only while the lane is not working |
| `deskweave.kvm.lane` | `{"lanePort": u16}` | the receiver's reply to `enter`: its own lane port |

Event, JSON form: `{"seq": u32, "moveSeq": u32, "fence": [dx, dy], "button": {"code": u16, "pressed": bool}}`,
or `"key": {...}` with the same fields, or `"scroll": {"axis": "vertical"|"horizontal", "v120": i32}`,
or `"scrollSmooth": {"axis": ..., "value": f64}`. Codes are Linux evdev codes (`BTN_LEFT` = 272,
`KEY_A` = 30) on every platform; macOS maps them in 04c.

Only one route may be active per sender; a new `enter` from the same sender replaces the old route
(release it first). Routes from two senders may be active at once.

## Wire: the input lane (UDP)

One UDP socket per daemon, bound to `0.0.0.0:0` when receiving is turned on (and kept until it is
turned off). Datagrams come from the peer IP of a paired link only; others are dropped without
decrypting.

**Keys.** For each link, call rustls `export_keying_material` with label
`EXPORTER-deskweave-input-lane-v1`, no context, 64 bytes. Bytes 0..32 are the key for datagrams
**sent by the TLS client** of that link; bytes 32..64 for datagrams **sent by the TLS server**.
Each side knows its TLS role.

**Datagram** (at most 1200 bytes):

| Offset | Size | Field |
|---|---|---|
| 0 | 2 | magic `44 57` ("DW") |
| 2 | 1 | version `01` |
| 3 | 1 | type: 1 MOVE, 2 EVENTS, 3 PING, 4 PONG |
| 4 | 8 | sequence number, u64 little-endian, per direction, starting at 1 |
| 12 | n | AES-256-GCM ciphertext of the body, then the 16-byte tag |

AES-256-GCM (`ring::aead::AES_256_GCM`; `ring` is already a dependency, add no other AEAD crate) with the direction's key, nonce = 4 zero bytes followed by the 8-byte sequence number
(little-endian), additional data = bytes 0..12. Reject any datagram whose tag fails, whose version
is not 1, whose type is unknown, or whose sequence number is a repeat or older than the newest
minus 64 (a 64-slot replay window).

**Bodies** (all little-endian):
- MOVE: `route u32`, `move_seq u32`, `event_seq u32`, `dx f64`, `dy f64`: running totals of motion
  since `enter` for that route. The order rules are in `docs/protocol.md`.
  The receiver injects `total - last_applied_total`, so lost or repeated MOVEs do no harm.
- EVENTS: `route u32`, `count u8` (1..8), then `count` events, each: `seq u32`, `move_seq u32`, `fence_dx f64`,
  `fence_dy f64`, `kind u8`, then by kind: 1 BUTTON `code u16, pressed u8`; 2 KEY
  `code u16, pressed u8`; 3 SCROLL `axis u8 (0 vertical, 1 horizontal), v120 i32`;
  4 SCROLL_SMOOTH `axis u8, value f64`. Senders repeat recent events; the receiver applies each
  `seq` once, in order (holding later ones until earlier ones arrive, on the lane or on TLS), and before applying an event first injects motion up to its fence
  (so a click never lands before the motion that preceded it).
- PING / PONG: `t_us u64`. A receiver answers PING with PONG carrying the same `t_us`.

**Test vectors** (key = bytes 0x00..0x1f, i.e. `000102…1f`). Put them in
`crates/deskweave/tests/fixtures/lane-vectors.json` and test both encoding and decoding:

| Case | Body (hex) | Datagram (hex) |
|---|---|---|
| MOVE, seq 1, route 7, move 3, after event 1, dx 12.5, dy -3.25 | `07000000030000000100000000000000000029400000000000000ac0` | `445701010100000000000000e29775307dc11e085f9d4f76ed53b2f6697d14cf960c3a61561efadb82a7145c6720d0159748938f7b1a097b` |
| EVENTS, seq 2, route 7, one event: seq 1, fence move 3 at (12.5, -3.25), KEY 30 pressed | `0700000001010000000300000000000000000029400000000000000ac0021e0001` | `4457010202000000000000009462c50c71c2cb954f1a383f58f3da83de62831731796aa7ac67deb6cc1d3ff24be6d7b41478406644ed9305ea2bf1a3e4` |
| PING, seq 3, t_us 1234567 | `87d6120000000000` | `44570103030000000000000069678f32ab4260bf3ae386896692b588cdafe1ff2dd9e8f8` |

Flipping any bit of a datagram must make decoding fail.

## Receiving: state and injection

A pure `Receiver` state struct per sender, unit-tested without a display: current route, last
applied motion totals, next expected event `seq`, held-back events, and the set of buttons and keys
currently pressed for that route. It turns MOVE/EVENTS/`move`/`events` input into injection calls
on a backend, and on `leave`, on a new `enter`, on link loss, when receiving is turned off, or when
no lane or TLS input arrives for 3 s while keys or buttons are held, it **releases every pressed
key and button** (TwinDesk `releaseAll`, `linux-input-stale.js`).

Starting position on `enter`: on X11, warp to the given fraction of the given edge of the screen
area (the union of monitors from RandR), 1 pixel inside. On Wayland and macOS, no warp (the
compositor or 04c handles it); just begin applying relative motion.

**Backends** (one chosen at start of receiving, same order as plan 03):
- X11 (`x11rb`, features `xtest` and `randr` added to the existing `xfixes`): relative motion with
  XTest `fake_input` (MotionNotify, relative), buttons (evdev 272..276 → X buttons 1, 3, 2, 8, 9),
  keys (X keycode = evdev code + 8), scrolling as buttons 4/5/6/7 (one click per 120 units,
  accumulate the remainder).
- Wayland: `input-emulation` `InputEmulation::new` with the wlroots backend if available, else
  libei through the RemoteDesktop portal. Store the portal restore token in
  `data_dir()/kvm-restore-token` (`0600`) so the user is asked only once.
- macOS: `input-emulation`'s macOS backend.
- None available: receiving cannot start; `kvm` command reports `"backend": "none"` with a reason.

## Settings and control

- `config.json`: `"kvm": {"receive": false}`.
- Control command `kvm`: `{"receive": true|false}` changes it live and saves it (same rules as
  `clipboard`); returns `{"receive", "backend", "lanePort", "sessions": [{"from": id, "route": n,
  "pressed": count}]}`.
- CLI: `deskweave kvm`, `deskweave kvm receive on|off`.

## Housekeeping (from the PR #12 review)

`deskweave` (the CLI): when a control-socket read or write times out (`WouldBlock` or `TimedOut`),
print `error: deskweaved did not answer within 5 s` and exit 1. Raise the read/write timeout from
2 s to 5 s. In `scripts/budget.sh`, when a CLI call fails, print which command failed before
exiting.

## Dependencies

| Crate | Version | Features | Target |
|---|---|---|---|
| `input-emulation` | git `https://github.com/feschber/lan-mouse`, `rev = "e2b0f9b423b23bf9e9603422eda9872f4dd577ee"` | `default-features = false`, features `wlroots`, `libei` | Linux |
| `input-emulation` | same git rev | `default-features = false` | macOS |
| `input-event` | same git rev | `default-features = false` | all |
| `x11rb` | `=0.14.0` (existing) | add `xtest`, `randr` | Linux |

`deny.toml`: allow this one git source (`[sources] allow-git = ["https://github.com/feschber/lan-mouse"]`).
Add the new names to `tests/deps.rs`. If the pinned crates pull in a crate that starts threads on
Linux (check `cargo tree`; for example a zbus executor), stop and report it under Questions with
the crate name.

## Tests

**Unit (`kvm` module):**
1. The three lane vectors encode and decode exactly; any flipped bit fails.
2. Replay window: repeats and anything older than newest minus 64 are dropped; a datagram within the
   window but out of order is accepted once.
3. Motion totals: repeated and lost MOVEs inject the right deltas; a new route starts from zero.
4. Events: applied once, in order; a gap is held until TLS fills it or passes it; a fence injects
   pending motion first.
5. Release: `leave`, a new `enter`, link loss, receive turned off, and 3 s of silence with keys held
   all release every pressed key and button, exactly once each.
6. Scroll accumulation: 60 + 60 units make one click; -120 one click the other way
   (TwinDesk `wheelscale.js`).
7. Inputs for another route, from an unpaired device, or while receive is off are ignored.
8. Key exporter split: with a fixed exporter output, the client-side and server-side keys are the
   right halves.

**Integration (`tests/kvm.rs`)**, using the raw test peer (paired), gated by
`DESKWEAVE_TEST_KVM=x11|wayland` (set by CI; otherwise print `skipped`):
1. X11 under `xvfb-run`: `enter` at the left edge at 0.5 moves the pointer there
   (`xdotool getmouselocation`); MOVE totals move it by the right amount; a BUTTON press and release
   produce a click (watch with `xinput test-xi2 --root` or `xev`); a KEY types a character into an
   `xterm` (or `xdotool` reports the key state).
2. X11: link loss while a key is held releases it (`xdotool` or `xinput query-state`).
3. Wayland (headless sway): `input-emulation` wlroots backend starts, accepts events, reports no
   error, and `swaymsg -t get_seats` still answers; the daemon's thread count stays 1.
4. Lane security: a datagram with a wrong key, a replayed sequence number, or from an address that
   is not a paired peer injects nothing.
5. Lane fallback: with the lane blocked (raw peer sends only TLS `move`/`events`), motion and
   events still arrive.

## CI changes

- `linux` job: install `xdotool`, `x11-utils`, `xterm`; run `tests/kvm.rs` under `xvfb-run -a` with
  `DESKWEAVE_TEST_KVM=x11`, and inside headless sway with `DESKWEAVE_TEST_KVM=wayland`.
- `macos-intel` job: unit tests only (CI cannot grant Accessibility).
- Budget: add "RSS with mouse and keyboard receiving on, no session" on Linux under Xvfb (limit:
  see `scripts/budget.sh`) and its thread count (= 1).

## Done when

- [ ] Wire format, keys and vectors exactly as above; vectors pass.
- [ ] Receiving works on X11 (functional test) and starts cleanly on wlroots; macOS builds.
- [ ] Everything pressed is released in every case listed.
- [ ] No thread added on Linux, also with receiving on; budgets pass, new lines in the PR body.
- [ ] CLI timeout message and `budget.sh` failure message as described.
- [ ] `docs/protocol.md` documents the `deskweave.kvm.*` packets and the input lane, including the
      vectors.
- [ ] The PR body has the TwinDesk test mapping for every TwinDesk test file listed.
