# 04b: Mouse and keyboard, capturing on Linux

## Goal

Make a Linux computer **drive** its paired neighbours: when the pointer pushes past a screen
edge that leads to another computer, capture local input, hide the cursor, and send motion,
buttons, keys and scrolling over 04a's wire; bring the pointer back when it returns, on a hotkey,
or when anything goes wrong.

After 04b, two Linux computers (X11, GNOME, KDE, sway, Hyprland) share one mouse and keyboard.
macOS capture is 04c; a Mac can already **receive** after 04a.

## References

- **Lan Mouse** @ `e2b0f9b423b23bf9e9603422eda9872f4dd577ee`: `input-capture/src/libei.rs`
  (InputCapture portal: zones, barriers, Activated/Deactivated, release with a cursor position),
  `input-capture/src/layer_shell.rs` (1 px edge surface, pointer lock, relative motion, keyboard
  shortcut inhibit), `input-capture/src/lib.rs` (`Position`, `CaptureEvent::{Begin, Input}`,
  `release`, `take_pressed_keys`), `src/` (how the service turns capture events into
  enter/leave). Known bugs to avoid repeating: #573 (edge shared with another output never
  crosses), #542 (GNOME bounce-back), #472 (session recreated on every zone change).
- **TwinDesk** @ `1004343`: `linux-helper/src/capture.c` (edge detection with resistance, dwell,
  cooldown and an arrival guard; grab, hide, park, return, swallowing held keys; double-tap Right
  Alt; 1500 ms dead-man), `linux-helper/src/crossing.c` (emergency return Ctrl+Alt+Super+Esc),
  `linux-helper/src/screens.c` (outer edges from RandR), `linux/kvm.js` (modes home / driving /
  driven, cursor lock, hold-a-key-to-cross, emergency return turns sharing off, release all on
  disconnect), `linux/pointeraccel.js`.
- Tests to port: `shared/test/kvm-edges.js`, `shared/test/kvm-geom.js`, `shared/test/kvm-moves.js`,
  `shared/test/kvm-map-identify.js`, `shared/test/crossing-all-platforms.js`,
  `shared/test/crossing-modifier-settings.js`, `shared/test/cursorlock.js`,
  `shared/test/emergency-return.js`, `shared/test/emergency-shortcut-settings.js`,
  `shared/test/jumpkeys.test.js`, `shared/test/layout.js`, `shared/test/layout-world.js`,
  `shared/test/layout-api.js`, `shared/test/layout-whole.test.js`, `shared/test/pointeraccel.js`,
  `shared/test/pinch.js`, `shared/test/linux-input-kinds.js`, `shared/test/helper-move.js`,
  `shared/test/movebench.js`. Cases about TwinDesk's multi-device mesh layouts map to "n/a: mesh is
  milestone 15"; about the layout UI to "n/a: settings window is milestone 06".
- Differences: TwinDesk always selects raw motion and polls every 20 ms; Deskweave's X11 backend
  uses XFixes pointer barriers so it wakes only at an edge, and selects raw motion only while
  capturing.

## Decisions for this task

| Topic | Decision |
|---|---|
| Layout | one neighbour per edge: `"kvm": {"send": false, "neighbours": {"right": "<deviceId>"}}`; edges `left`, `right`, `top`, `bottom` of the whole desktop (union of monitors) |
| X11 capture | our own, `x11rb` (`xfixes` barriers + XInput 2.3 barrier events, `xinput` raw motion while captured, grabs, `XFixesHideCursor`); both on the existing connection fd through `AsyncFd` |
| Wayland capture | Lan Mouse `input-capture` at the pinned rev: `libei` (InputCapture portal: GNOME 45+, KDE 6.1+, Hyprland) else `layer_shell` (sway, other wlroots); `default-features = false` |
| Return | the **driven** computer decides: when its pointer reaches the edge that leads back, it sends `deskweave.kvm.return`; 04a's receiver gains this |
| Sending path | 04a's wire: `enter`, lane MOVE/EVENTS (and TLS fallback), `leave` |
| Safety | emergency chord, dead-man on lost PONGs, release everything on every exit path |
| Default | sending off (`"send": false`); nothing is captured until turned on and a neighbour is set |
| Threads | none added (budget run proves it with sending on under Xvfb) |

## Layout and control

- Config: `"kvm": {"receive": ..., "send": false, "neighbours": {}}`. A neighbour must be a paired
  device; one device may sit on only one edge.
- Control command `kvm` gains `{"send": bool}`, `{"place": {"device": id, "edge": edge}}`,
  `{"unplace": id}`; returns the layout and `"state": "home" | "driving" | "driven"` plus the
  current route.
- CLI: `deskweave kvm send on|off`, `deskweave kvm place <id> <left|right|top|bottom>`,
  `deskweave kvm unplace <id>`.
- Only edges whose neighbour is **connected** are armed; arming follows links coming and going.

## Crossing rules (pure, unit-tested `crossing` module)

Port TwinDesk's rules (from `capture.c` and `kvm.js`), as one state machine fed timestamped
pointer samples and button state:
- Cross only after pushing past the edge by **120 px of accumulated outward motion** (resistance),
  held for **150 ms** (dwell), with no mouse button held.
- **Cooldown 250 ms** after any crossing in either direction.
- **Arrival guard:** right after the pointer arrives back home, ignore the edge it arrived through
  for 500 ms or until it has moved 8 px inward.
- Position along the edge is a fraction 0..1 of the edge length, sent in `enter` and used on return.
- **Hold-a-key-to-cross** (optional, off by default): config `"crossModifier": "none"|"ctrl"|"alt"|"shift"|"super"`; when set, cross only while it is held (TwinDesk `crossing-modifier-settings.js`).
- **Cursor lock** (`"cursorLock": false`): when on, never cross automatically; only the hotkey switches.

## Capturing

**Start** (state home → driving): grab pointer and keyboard (X11: `GrabPointer` and `GrabKeyboard`,
retry up to 5 times 20 ms apart; Wayland: the backend's capture begins), hide the cursor, park the
pointer (X11: warp to the centre of the screen and keep it there), send `enter` with a new route,
start the lane PING every 250 ms (only while driving), select raw motion (X11 XI2 `RawMotion`,
`RawButtonPress/Release`, `RawKeyPress/Release` on the root).
**Forward**: relative motion as running totals on the lane (send at most every 4 ms, re-send the
latest total at +8 ms and +24 ms like TwinDesk); buttons, keys and scrolling as numbered, fenced
EVENTS on the lane **and** as `deskweave.kvm.events` on TLS.
**Stop** (driving → home), on any of: `deskweave.kvm.return` from the driven computer; the
emergency chord; the switch hotkey; 1500 ms without a PONG (dead-man); the link dropping; sending
turned off; the daemon stopping. Then: send `leave`, ungrab, show the cursor, place the pointer at
the edge it left through at the position from `return` (or where it left), 1 px inside, and keep
swallowing keys that were held when control returned until they are released (so a held key does
not auto-repeat locally).

**Hotkeys** (handled while driving, never forwarded):
- Emergency return **Ctrl+Alt+Super+Esc**: stop now and turn sending off (TwinDesk turns sharing
  off too).
- Switch: double-tap **Right Alt** within 400 ms toggles between home and the last neighbour.

## Receiving side additions (04a code)

The driven computer runs the same edge detection on its own screen for the edge that leads back
to the sender (the edge opposite the one it entered through), using its own capture backend in a
**watch-only** mode (X11: barrier events, never grab; Wayland: the backend's barrier on that edge).
When it triggers, send `deskweave.kvm.return {"route": u32, "position": 0..1}` and release
everything for that route. New packet: add it to both capability lists and `docs/protocol.md`.

## X11 capture details

On the existing `x11rb` connection (features `xfixes`, `xinput`, `xtest`, `randr`):
- Compute the outer edges of the desktop from RandR monitors; create an XFixes pointer barrier
  along each armed outer edge (only where no other monitor continues the edge; TwinDesk
  `screens.c`).
- Select XI 2.3 `BarrierHit` / `BarrierLeave` on the root; feed `dx`/`dy` from `BarrierHit` events
  into the crossing state machine. Release the barrier for the event (`XIBarrierReleasePointer`)
  only when crossing.
- Recompute barriers on RandR `ScreenChangeNotify`.
- At idle (home, no barrier hit) the daemon receives **no** X events: no raw motion selected, no
  timers.

## Wayland capture details

`input-capture::InputCapture` with the backend chosen by the crate (libei portal first, then
layer_shell). `create(handle, Position)` for each armed edge; `CaptureEvent::Begin` maps to start;
`Input(Event)` events are forwarded; on stop call `release()` and send key-ups for
`take_pressed_keys()`. Recreate capture handles only when the armed edges change, not on every
event (Lan Mouse #472). GNOME and KDE show a consent dialog each session (their portals do not
persist InputCapture yet); log once at `info` that consent is needed.

## Tests

**Unit (`crossing` module):** resistance, dwell, cooldown, arrival guard, button held, cross
modifier, cursor lock, fraction mapping on every edge, multi-monitor outer-edge computation from
given monitor rectangles (TwinDesk `kvm-edges.js`, `kvm-geom.js`, `layout*.js` cases), and the stop
paths (each must lead to exactly one `leave`, ungrab and show-cursor).
**Unit (forwarding):** running totals with re-sends; events numbered, fenced, sent on both paths;
dead-man after 1500 ms without PONG; emergency chord turns sending off.

**Integration (`tests/kvm_capture.rs`)**, gated by `DESKWEAVE_TEST_KVM=x11|wayland`:
1. X11, two daemons A (sender) and B (receiver) on two Xvfb displays, paired, B receiving, A with B
   placed `right`: drive A's pointer to the right edge with `xdotool` (XTest moves count as real
   pointer motion for barriers) past the resistance; B's pointer appears at B's left edge at the
   same fraction; A's cursor is grabbed. Move on A; B's pointer moves. Click on A; B sees a click.
   Type on A (`xdotool key` on A's display); B receives the key.
2. Return: move B's pointer to its left edge (driven by A's motion): control returns to A, A's
   pointer is at A's right edge, A is ungrabbed.
3. Emergency chord on A: A ungrabs, sending turns off, B releases everything.
4. Dead-man: block the lane and TLS to B (stop B) while driving: A ungrabs within 2 s.
5. Held key across return: a key held on A when control returns is released on B and not repeated
   on A.
6. Wayland (headless sway): layer_shell capture starts for an armed edge and the daemon stays
   single-threaded; full input simulation on headless sway is not required.

## CI changes

`linux` job: run `tests/kvm_capture.rs` under two Xvfb displays and under headless sway. Budget:
add "RSS with sending on, one neighbour placed, idle at home" on Linux under Xvfb (same 6 MiB
limit) and its thread count (= 1) and its CPU over 30 s (≤ 20 ms: barriers must not wake it).

## Done when

- [ ] Two Linux computers share one mouse and keyboard on X11 in CI (tests 1-5).
- [ ] Wayland capture starts through the portal or layer-shell; single thread kept.
- [ ] At home and idle with sending on: 0 timers, no X events, budgets pass.
- [ ] Every stop path releases everything exactly once.
- [ ] `docs/protocol.md` has `deskweave.kvm.return`.
- [ ] The PR body has the TwinDesk test mapping for every TwinDesk test file listed.
