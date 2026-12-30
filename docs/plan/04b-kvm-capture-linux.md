# 04b: Mouse and keyboard, capturing on Linux

> **Built.** Since [04e](04e-own-capture.md) and [04g](04g-own-capture-everywhere.md) the capture on Wayland is our own code
> (`edge_portal.rs`, `edge_strips.rs`), and nothing of Lan Mouse is left. The switch is `deskweave allow <device> control` (05c).

Revision 3. Rewritten after the gate 0 plan review and its re-check (see `docs/review.md`).

## Goal

A Linux computer **drives** its paired neighbours. When the pointer pushes past a screen edge
that leads to another computer, Deskweave:
- captures local input;
- hides the cursor;
- sends motion, buttons, keys and scrolling over 04a's wire.

The pointer comes back when it reaches the far edge on the other computer, on a hotkey, or when
anything goes wrong.

After 04b, two Linux computers (X11, GNOME, KDE, sway, Hyprland) share one mouse and keyboard,
and Linux can drive a Mac (a Mac can already receive after 04a). Mac capture is 04c.

## References

**Lan Mouse** at `e2b0f9b423b23bf9e9603422eda9872f4dd577ee`:
- `input-capture/src/lib.rs`: `InputCapture`, `Position`, `CaptureEvent::{Begin, Input}`,
  `create`, `destroy`, `release`, `take_pressed_keys`.
  - `release()` clears the pressed keys, so call `take_pressed_keys()` first.
  - `create()` panics on a reused id.
- `input-capture/src/libei.rs`: the InputCapture portal.
  - Any create or destroy recreates the session (#472), and on GNOME and KDE that means a new
    consent dialog.
  - `release()` puts the pointer 1 px inside the zone.
- `input-capture/src/layer_shell.rs`: a 1 px edge surface and pointer lock.
- `src/capture.rs`: the "EnterOnly" pattern (capture, then release at once), used for the way
  back.
- Known bugs to avoid: #573 (an edge shared with another output never crosses), #542 (GNOME
  bounce-back), #472.

**TwinDesk** at `1004343`:
- `linux-helper/src/capture.c` (all numbers below come from here):
  - edge rules: resistance, dwell, reset after a 300 ms gap, cooldown, arrival guard;
  - the grab, and the release of keys still held when control returns;
  - Right Alt held and replayed;
  - sender-side key repeat;
  - absolute pointers.
- `linux-helper/src/crossing.c`: the emergency chord.
- `linux-helper/src/screens.c`: outer edges.
- `linux-helper/dev/xt.c`, `linux-helper/dev/helper-test.js`: the test harness (relative XTest
  motion).
- `linux/kvm.js`:
  - the modes: home, driving, driven;
  - silence and take timeouts;
  - the grab lost to another app;
  - local input on the driven side taking control back.
- `shared/protocol.js`: KVM timings.
- `shared/inputlane.js`: the lane-down rule, 2 ms move pacing, re-sends, the ping re-send.

**Tests to port.** Each case is either `ported` or `n/a` with a reason:
- Edges and geometry: `shared/test/kvm-edges.js`, `kvm-geom.js`, `kvm-moves.js`,
  `kvm-map-identify.js`, `kvm-silence-home.js`.
- Crossing: `crossing-all-platforms.js`, `crossing-modifier-settings.js`.
- Cursor lock and emergency: `cursorlock.js`, `emergency-return.js`,
  `emergency-shortcut-settings.js`.
- Keys and layout: `jumpkeys.test.js`, `layout.js`, `layout-world.js`, `layout-api.js`,
  `layout-whole.test.js`.
- Lane: `inputlane-kvm.js`.
- Linux input and helper: `linux-input-kinds.js`, `helper-move.js`, `movebench.js`.
- Already n/a, with these reasons:
  - `pointeraccel.js` and `pinch.js`: TwinDesk's evdev Wayland backend; Deskweave uses the
    portal and layer-shell instead.
  - Mesh layout cases: milestone 15.
  - Layout UI cases: milestone 06.

## Decisions for this task

| Topic | Decision |
|---|---|
| Layout | one neighbour per edge: `"kvm": {"send": false, "neighbours": {"right": "<deviceId>"}}`; edges `left`, `right`, `top`, `bottom` of the whole desktop |
| X11 capture | our own, on a **new** `x11rb` connection, open while sending is on or while driven; barriers (XFixes) and XI 2.3 barrier events; XI raw events only while driving |
| Wayland capture | Lan Mouse `input-capture` at the pinned rev, a git dependency with `default-features = false, features = ["libei", "layer_shell"]`; it picks the portal (GNOME 45+, KDE 6.1+, Hyprland) or layer-shell (sway and other wlroots) |
| Edge rules | one pure `crossing` module used by both backends and both sides |
| Way back | the **driven** computer detects its return edge with its own capture backend in "enter only" mode and sends `deskweave.kvm.return` |
| Link health | TwinDesk's rules: the lane is down after 3 missed PONGs (fall back to TLS, with a TLS ping); go home after 2000 ms of silence from the peer; give up after 1000 ms if the peer does not accept |
| Default | sending off; nothing is captured until sending is on and a connected neighbour is placed |
| Threads | none added |

## Layout and control

- **Config:** `"kvm": {"receive": ..., "send": false, "neighbours": {}, "crossModifier": "none"}`.
  - A neighbour must be a paired device.
  - A device may sit on one edge only.
- **Control command `kvm`** gains `{"send": bool}`, `{"place": {"device": id, "edge": e}}` and
  `{"unplace": id}`. It returns:
  - the layout;
  - `"state": "home" | "driving" | "driven"`;
  - the route;
  - `"lane": "up" | "down"`.
- **CLI:** `deskweave kvm send on|off`, `deskweave kvm place <id> <edge>`,
  `deskweave kvm unplace <id>`.
- **Capture handles:**
  - Created once for every placed neighbour while sending is on. Each gets a fresh id, never
    reused (Lan Mouse panics on a reused id).
  - Never recreated when a link comes or goes. Otherwise GNOME and KDE would ask for consent
    again on every reconnect.
  - Recreated only when the layout or the monitor setup changes.
  - A capture that begins on an edge whose neighbour is offline is released at once.
  - Portal set-up runs in a `spawn_local` task (consent can take as long as the user takes).
    Log once at `info` that consent is needed.

## Crossing rules (pure `crossing` module, unit-tested)

The module is one state machine. It is fed timestamped relative motion along the edge's normal,
plus button and modifier state. These are TwinDesk's rules (`capture.c`):
- **Resistance:** cross after 120 px of outward motion (60 since plan 04d).
- **Dwell:** the push must also last 150 ms. With resistance 0 there is no dwell.
- **Gap reset:** a pause over 300 ms in the push resets it (600 since plan 04d).
- **Buttons:** never cross with a mouse button held. On Wayland the portal does not tell; see
  "A button held at home" below.
- **Cooldown:** 250 ms after any crossing, in either direction.
- **Arrival guard:** on the side the pointer just arrived on, ignore the edge it came through
  for 500 ms, or until it has moved 8 px inward. This applies at home after a return, and on
  the driven side after an enter.
- **Cross modifier** (`crossModifier`, `none` by default): cross only while that key is held.
- **Position:** the point along the edge is a fraction from 0 to 1. On X11 it is sent in
  `enter` and used on return. On Wayland the position comes back as "1 px inside, where the
  capture began"; this was a documented limitation until 04e and 04g.
- **Cursor lock:** TwinDesk's is a key (Scroll Lock) that blocks automatic crossing. Port it as
  is: while Scroll Lock is on, do not cross. While driving, tell the driven side with
  `deskweave.kvm.lock` `{route, on}`, right after `enter` if it is on and at every change; it then
  stops watching its edge (TwinDesk `kvm.lock`: `cursorlock.js`, `linux/kvm.js`). Never ignore a
  `return`: the driven side has already released everything when it sends one.

## Sending side

### Detecting the edge (home)

- **X11:**
  - Create an XFixes pointer barrier on each outer edge that leads to a connected neighbour.
    An outer edge is one with no other monitor beyond it (TwinDesk `screens.c`; this avoids
    Lan Mouse #573).
  - Select XI 2.3 `BarrierHit` and `BarrierLeave` on the root window, and feed the barrier
    deltas into `crossing`.
  - Barriers stop only relative motion. Absolute pointers (tablets, VM pointers) never cross:
    this is a documented limitation.
  - Recompute the barriers on RandR changes. If an armed edge disappears, go home.
  - At home and idle, no X events arrive and no timers run.
  - While this computer is **driven**, edge detection at home is off (TwinDesk `capture.c`). This
    stops its own sending barrier and its return barrier from both firing on a shared edge.
- **Wayland:**
  - `CaptureEvent::Begin` arrives as soon as the pointer touches the edge, which is before
    resistance and dwell are met.
  - From `Begin`, feed motion into `crossing` **without forwarding anything**.
  - When it crosses, start driving.
  - When the push stops, with the gap above, an inward move, a button held or the cross modifier
    missing, call `release()`. The pointer goes back 1 px inside.

### A button held at home

Added later. On X11 the held buttons are known. The portal of Wayland reports only what comes after `Begin`, so a window,
a file or a selection crossed as a bare pointer, and hung on it until the next click. On GNOME:

1. **Asked at each `Begin`** (`kvm/wayland_held.rs`): is a button held in an X11 program (`QueryPointer`)? Is a file or a text
   dragged out of a Wayland program? GNOME offers it as `XdndSelection`, and refuses when nothing is dragged. Held: the push
   does not count, and the input is given back at once. So a release nearly always stays at home.
   - **XWayland is never started for this.** It takes about 95 MB, and GNOME keeps it until logout. It runs if
     `/proc/net/unix` shows a program that is connected to the socket of `DISPLAY`. If not, nothing is asked. Each question has
     its own connection, which ends with the answer.
   - **Nothing blocks.** The input is ours while we ask, and a program can keep the X server for itself (`GrabServer`). To
     connect, to ask and to get the answers has one limit of 50 ms. After that the push counts as held, and XWayland is not
     asked again for 5 seconds: the pointer crosses as in 2.
   - **The window that asks stays until GNOME has answered** (`SetCloseDownMode`). GNOME Shell 46 crashes, and the session
     ends, if it refuses `XdndSelection` to a window that is gone. That happened in the try, when a push ended just then.
   - **An old "held" does not count.** After a drag of an X11 program that ended outside of every X11 window, XWayland says
     "held" until the pointer is over one again. So it counts only with input in the last 2 seconds (`IDLETIME`).
   - **Since plan 04e, on GNOME 46 to 50**, a see-through X11 window along the edge also tells of a window that is moved, of marking
     text and of a scroll bar. What follows is for all other cases.
2. **What was not known before:** a window that is moved, marking text or a scroll bar in a Wayland program, and without
   XWayland everything. The sign is a release that we never saw pressed. Then the pointer comes home, and home gets the
   release (`Repair` in `kvm/wayland_capture.rs`):
   - GNOME takes a release only from a device that has pressed the button. So the button is pressed while we still have the
     input, where only we see it. We wait up to 1 second for that press: if GNOME stands still for longer, it can come after
     the input is given back, and then a program sees a click.
   - The input is given back. When the edge has not taken it again for 30 ms, or after 1 second, the button is let go.
   - If the release was seen when the input was just given back (1), the pointer is first moved 4 pixels outward, so that we
     get the input once more. If the edge does not take it, that is done six times in 0.2 s, further each time, up to 64 pixels:
     GNOME 46 needs some milliseconds to give the input back, and by then a quick hand has left the edge.
   - If the capture ends in between, the button is let go after that. A second button that was held has its turn after the first.
3. This needs what injects input, so a device that may control this computer. Without it the input is only given back:
   what is let go while the hand still pushes hangs until the next click.

Elsewhere than on GNOME (`XDG_CURRENT_DESKTOP`) nothing of this happened; since 0.2.3 the pointer comes home on KDE Plasma 6, too. Measured on GNOME 46 with the branch
`try/gnome-drag`: seven kinds of drags, with XWayland and without. Since 04e the job `gnome` in CI tries a window,
marked text, a scroll bar and files (`scripts/gnome-desktop-test.py`). **Run that branch by hand when
these two files or the version of GNOME change.**

### Driving

1. **Grab and hide.**
   - X11: `GrabPointer`, then `GrabKeyboard`. If either fails, retry every 10 ms, as an async
     sleep, at most 5 times. If only one succeeds, release it and do not cross.
   - X11: hide the cursor (XFixes) and park the pointer in the screen centre.
   - X11: select XI raw motion, buttons and keys on the root window.
   - Wayland: the capture is already active.
2. **Start the link.**
   - Bind the sender's lane socket, if 04a only binds it while receiving.
   - Send `enter` with a new route: 1 on a new link, then one higher each time, also after
     unpairing and pairing again. `lanePort: 0` in the answer means TLS only.
   - Start the lane PING every 250 ms.
3. **Forward.**
   - Motion: send the **accelerated** deltas (TwinDesk `capture.c`) as running totals on the
     lane, at most every 2 ms. Re-send the latest total at +8 ms and +24 ms, and with each
     PING for 3 s after the last move. Number the moves of a route from 1, and put the number
     of the last event sent into each one.
   - Buttons, keys and scrolling: numbered EVENTS on the lane, fenced with the number and
     totals of the last move, and **always** as `deskweave.kvm.events` on TLS too, in order.
     The receiver waits for the TLS copy when a lane datagram is lost.
   - Each lane packet of events also carries those before it, up to 8 in all, and the last one goes again at +8 ms and +24 ms.
     So a lost event does not wait for TCP. The times are those of the moves, with a count of their own: a mouse
     that moves would put the events off each time. These events belong to one crossing: they are gone with it, whatever ends it (the pointer
     comes home, the emergency keys, the link is lost, sharing is turned off, Weave stops). Nothing else clears them. While
     the lane is down none are sent again, and with its first answer the last ones go again. The lock changes nothing.
   - Key repeat: generate repeats on the sender while a non-modifier key is held, the way
     TwinDesk does. The receiver never sees a held key go silent.
4. **Lane health.**
   - After 3 PING intervals without a PONG, the lane is down. Motion then goes as
     `deskweave.kvm.move` on TLS, and the lane keeps pinging to come back.
   - While the lane is down, A also sends `deskweave.kvm.ping {"route"}` on TLS every 500 ms,
     and B answers `deskweave.kvm.pong {"route"}`. Add both to the capability lists and
     `docs/protocol.md`. KDE Connect links have no app-level ping, so this is needed.
   - Liveness is a lane PONG, a `deskweave.kvm.pong` or any other `deskweave.kvm.*` packet
     from the peer.
   - If no `deskweave.kvm.lane` reply (the accept) comes within 1000 ms of `enter`, go home.

### Going home

Go home on any of these:
- `deskweave.kvm.return` from the driven computer;
- the emergency chord;
- the switch hotkey;
- 2000 ms of silence from the peer;
- the link dropping;
- no accept within 1000 ms;
- sending turned off;
- the neighbour unplaced or unpaired;
- the armed edge removed (not built: driving goes on, and the pointer lands on what is left);
- the grab lost to another app (X11 `FocusOut` with mode `NotifyGrab` on the grab window).
  While A holds the grab, a screen locker cannot lock; this is documented;
- the portal deactivating, pointer lock being lost, or the capture stream ending or failing;
- the daemon stopping.

Every path runs the same `go_home()`, exactly once:
1. Send `leave`, if the link is up.
2. Wayland: call `take_pressed_keys()`, then `release()`.
3. X11: show the cursor, and place the pointer 1 px inside the edge it left, at the position
   from `return` (or where it left).
4. X11: keep the grab only until every key and button that was held is released, at most
   3000 ms, then ungrab. This stops a held key from repeating locally.
5. Wayland cannot hold keys back after `release()`. This is documented.

### Hotkeys

Hotkeys are handled only while driving, and never forwarded:
- **Emergency** Ctrl+Alt+Super+Esc: go home and turn sending off.
- **Switch:** double-tap Right Alt within 400 ms goes home.
  - A single Right Alt is held back, the way TwinDesk does it. If another key follows, it is
    replayed with it, so AltGr typing still works.
  - Switching from home to a neighbour by hotkey is out of scope. It would need key events at
    home, and that breaks "no X events at idle".

## Receiving side additions (04a code)

- **Return edge.** The return edge is the one opposite the edge entered through. Create its
  capture handle on the **first** enter, keep it while receiving is on, and rebuild it only when
  the entered edge changes. On GNOME and KDE every new handle means a new portal session and a
  new consent dialog, so never create and destroy it per crossing.
  - X11: a barrier, watched, never grabbed. 04a's injected relative motion hits it, and the
    barrier deltas feed `crossing`.
  - Wayland: on `Begin`, call `release()` at once and mark the pointer as "at the return
    edge". From then on, feed the outward part of the motion **B injects itself** into
    `crossing`; TwinDesk feeds its return check the same way (`capture.c`). Moving 8 px or more
    inward clears the mark.
  - Apply the arrival guard. When `crossing` crosses, send
    `deskweave.kvm.return {"route": u32, "position": 0..1}` and release everything for that
    route.
  - Add the new packet to both capability lists and `docs/protocol.md`.
- **Held keys must not time out.** 04a releases held keys after 3 s without moves or events.
  Since the PR #14 review every lane datagram and every `deskweave.kvm.*` packet resets that
  timer. Route `deskweave.kvm.ping` to the KVM manager, so that it counts on the TLS fallback.
- **Local input takes control back.** Real local input on the driven computer releases
  everything and sends `return` (TwinDesk `kvm.js`). Sources of local input:
  - X11: XI raw events from a device other than the XTest one.
  - Wayland: input outside our virtual devices is visible only at an edge: see below.
- **Emergency on the driven side.** If the X11 driven side sees the chord on a real device, it
  releases and sends `return`.

### A hand at a driven computer (Wayland)

Added later (issue 119). While driven, `Begin` gave the input back at once, so the mouse of this computer never got out.

- **Tried first**, on GNOME 46.0, 48 and 50.1: after `Begin` the portal gives us the motion of a hand and our own, one by one, in the
  order in which they were made, and with nothing that says which is which. The time in them is GNOME's for both. Our own came back within
  1 ms, and within 44 ms with twice as many busy programs as processors.
- **So we tell them apart by the clock.** Within 250 ms after the last thing that we injected, `Begin` is taken for our own, and gives the input
  back at once, as before. Later it is a hand. Then the input stays with us, and its motion goes through the same `crossing` as at home.
- As soon as the other computer sends anything, the input goes back, and what was pushed until then does not count any more: on a
  desktop that is late several times in a row its motion alone would add up to a push. Nothing counts either while that computer
  holds a key or a button.
- **What it sends waits until the input is home**, in its order (about 5 ms). Otherwise GNOME gives it to us: on 46 and 50 the first
  key after a touch was lost in 39 or 40 of 40 tries, and a key that was let go during a push here hung in 10 to 21 of 40. Now 0.
- GNOME may have taken the input a moment before we know it. Then the key comes to us, and `Captured::Swallowed` sends it home once
  more. A second release alone does nothing there, so the opposite goes first, while the input is still ours.
  This is for a key that comes within 250 ms of something that was injected, also when control has just ended: a key that the other
  computer still held while its pointer went back through the edge hung in 12 of 12 tries, now 0. A key later than that is from
  a hand here, which gets the input back with its first key, as at home.
- **What remains:** motion of that moment is lost, a few pixels. If a hand here pushes without a pause while somebody types over there, and the computer is fully busy,
  letters can get lost or come twice (7 to 15 places in 90 letters; when it is calm, about 1 letter in 300 comes twice). With the library (KDE, sway, until 04g) nothing said when the input was home, so
  there the first motion or key could still get lost, and a key could hang until it was pressed again.
- When it crosses, the session ends first (`return`), and only then `enter` goes out, if the edge leads to a computer that may be
  controlled. Both packets are old, so the other computer needs no new version. For a second it cannot come in again.
- A window or a file in the hand stays here, as the desktop is asked the same as at home. Files do not cross then.
- **Added in December 2026: the look.** By the rules above a mouse over there that trembles kept this computer: the push of a hand ended it in 0 of 10
  tries on GNOME, KDE and sway. Now, when `Begin` comes within those 250 ms, the input stays with us for a moment, and all that the other computer sends waits. So its
  own motion ends at once, and what still moves after 250 ms is a hand: that ends the control, and the pointer stays here. If nothing moves for 40 ms there is
  no hand, and the other computer goes on; the next look comes 300 ms after this one began at the earliest. No pixels are compared, so scaling and
  acceleration do not matter.
- **What remains:** both mice move one pointer. Against wide jumps and a steady pull only turning Weave off helps: a shortcut of the desktop for
  `deskweave pause on` works without the pointer, the menu only if one can still click it.
- After the hand has won, nothing is typed any more that the other computer sent before; if that computer leaves by itself, it is. The same at a lock, when the link
  ends, and when control is turned off.
- A button that the other computer lets go while the input has just become ours is let go at home once more, like a key. Before, that began the repair for a hand's
  button, which holds the pointer at the edge, and quick clicks began it again and again.
- With a key or a button held over there, or Scroll Lock on, a push now ends the control, too, but does not go over: what is held must be let go here.

| Tried on GNOME 46 and 51.2, KDE 6.8, sway 1.9 (each of them) | Before | Now |
|---|---|---|
| The other mouse is still | 10 of 10, 0.28 s | 10 of 10, 0.28 s |
| It trembles, 3 px every 4 ms | 0 of 10 | 10 of 10, 0.34 to 0.41 s |
| It moves in circles, 13 px every 4 ms | 10 of 10, 0.5 to 2.2 s, as it runs out by itself | 10 of 10, 0.39 s |
| It jumps by 500 px, to and fro (GNOME 51.2) | | **0 of 8** in 6 s |
| It pulls away from the edge steadily, by 9 px or more each time | | the hand does not reach the edge |
| It comes in again as soon as it may | not tried | 10 of 10, 0.6 s at most, and 0.3 s the second time |
| Nobody here, the other one alone, 4 times 5 minutes | | ended as by a hand: 0 |
| It goes over and home by itself | | 100 of 100 |

## Feature switch

- Id `kvm-send`, off by default, in the Cargo feature `kvm`. Packet types: those of `kvm-receive`.
- `input-capture` becomes `optional = true` and belongs to `kvm`; its `libei` feature and
  `tokio-util` belong to `kvm-portal`. Without the portal, GNOME and KDE on Wayland report that
  this program was built without portal support.
- Turning it off ends the session, and closes the capture connection and its task.

## Dependencies

| Item | Version or source | Why |
|---|---|---|
| `input-capture` | git, Lan Mouse rev `e2b0f9b`, features `libei`, `layer_shell` | Wayland capture |
| `tokio-util` | `=0.7.18` | pulled by `libei.rs` |
| `wayland-protocols` feature `unstable` | the version already locked | needed by `layer_shell` |
| `x11rb` feature `xinput` | added to the existing `=0.14.0` with `xfixes`, `xtest`, `randr` | barrier and raw events |

The PR body lists the `cargo tree` difference.

**Expected budgets** (Linux):
- the binary grows by about 0.3 MB (layer-shell and the capture logic; the portal stack is
  already linked) and stays under 6 MiB;
- with sending off, idle CPU is **unchanged** and own memory grows by under 50 KiB (constant data
  of the larger program): no capture code runs, no connection is
  opened and nothing is allocated;
- with sending on and idle at home, RSS rises by at most 256 KiB (the X11 connection and the
  barriers).

If idle RSS fails, first make sure nothing from capture is set up while sending is off. Raise
no limit without the architect.

## First task: a spike (commit it as a test)

Prove that, under Xvfb, an XFixes barrier with XI 2.3 selected:
- produces `BarrierHit` for `xdotool mousemove_relative`;
- releases with `XIBarrierReleasePointer`.

If this does not work in CI, stop and write a `PLAN-QUESTION`. Do not fall back to polling.

## Tests

**Unit, `crossing`:**
- resistance, dwell, the zero-resistance case, the 300 ms gap, cooldown, the arrival guard on
  both sides, a button held, the cross modifier, cursor lock;
- the fraction on every edge;
- outer edges from monitor rectangles (TwinDesk `kvm-edges.js`, `kvm-geom.js`, `layout*.js`).

**Unit, driving:**
- running totals with re-sends;
- 2 ms pacing;
- events numbered, fenced and sent on both paths;
- sender-side repeat (no repeat for modifiers);
- the lane down after 3 missed PONGs, then the TLS fallback;
- home after 2000 ms of silence (`kvm-silence-home.js`);
- home after 1000 ms without an accept;
- Right Alt held and replayed, and the double-tap;
- the emergency chord turns sending off;
- every go-home path calls `go_home()` exactly once.

**Integration, `tests/kvm_capture.rs`**, gated by `DESKWEAVE_TEST_KVM=x11|wayland`. Two daemons,
A (sender) and B (receiver), on two Xvfb displays, paired, with B receiving and B placed to the
right of A:
1. **Cross.** Drive A's pointer right with `xdotool mousemove_relative` past the resistance.
   - B's pointer appears at B's left edge, at the same fraction.
   - A is grabbed.
   - Moving on A moves B; a click on A clicks on B; `xdotool key` on A types on B.
2. **Held key.** Hold a key on A for 4 s without moving. B still holds it, and it repeats there.
3. **Return.** Move right to B's left edge, then left past the resistance. A gets control back,
   at its right edge, and is ungrabbed.
4. **Emergency.** The chord on A ungrabs A, turns sending off, and B releases everything.
5. **Silence.** Freeze B with `kill -STOP`. A goes home within 2.5 s. Then `kill -CONT` B.
6. **Not accepting.** With receive off on B, crossing on A returns within 1.5 s and A is
   ungrabbed.
7. **Held across return.** A key held on A when control returns is released on B and does not
   repeat on A.
8. **Wayland (headless sway).** layer-shell capture is created for an armed edge, and the
   daemon stays single-threaded and answers `status`. Full input simulation on headless sway
   is not required.

## CI changes

- `linux` job: install `xdotool` and `sway`. Run `tests/kvm_capture.rs` under two Xvfb
  displays and under headless sway.
- Budget: add a row with sending on, one neighbour placed and connected, idle at home under
  Xvfb. Same RSS limit, 1 thread, and at most 20 ms of CPU over 30 s, so that barriers are
  proven not to wake the daemon.

## Done when

- [ ] The spike passes in CI.
- [ ] Two Linux computers share one mouse and keyboard on X11 in CI (tests 1 to 7).
- [ ] Wayland capture starts through the portal or layer-shell, on a single thread.
- [ ] At home and idle with sending on: no timers, no X events, and the budgets pass.
- [ ] Every go-home path runs `go_home()` exactly once.
- [ ] `docs/protocol.md` has `deskweave.kvm.return`.
- [ ] `docs/architecture.md` lists the limitations:
  - Wayland: the return position;
  - Wayland: held keys after `release()`;
  - Wayland: local input on the driven side is seen only at an edge;
  - Wayland: a receiver ignores the entry position, because 04a does not warp on Wayland;
  - X11: absolute pointers never cross;
  - X11: the screen cannot lock while driving.
- [ ] The spike also proves 04a's own injected motion hits a return barrier.
- [ ] The PR body has the TwinDesk test mapping for every file listed.
