# 04e: Our own capture on Wayland, and a held button that stays at home

## Goal

- With a held button the pointer stays at home on GNOME 46 to 50, as on X11 and on a Mac: also while a window is moved, text
  is marked or a scroll bar is pulled. GNOME 51 needs one more step first, see "GNOME 51".
- The pointer can be given back 200 pixels inside the edge. Part 2 of 07c needs that to end a drag.
- The capture on Wayland is our own code, a step of issue #59. The library `input-capture` goes.

Nothing is copied, translated or reworded from lan-mouse, TwinDesk, Deskflow or another GPL project. We follow the
specifications of the portal, of libei and of the Wayland protocols, and the documents of `ashpd` and `reis` (MIT).

## What people see

| | Before | After |
|---|---|---|
| Drag a file or a text to the edge (GNOME) | stays at home | the same |
| Drag a window, mark text, pull a scroll bar in a Wayland program to the edge (GNOME 46 to 50) | the pointer crosses with the button held, and comes home by itself when it is let go | stays at home, and the drag goes on as if nothing had happened |
| The same on GNOME 51 | the pointer crosses with the button held, and comes home when it is let go | the same, until that step |
| The bare pointer crosses | after 0.19 s | the same |
| The bare pointer, while a menu or the overview of GNOME is open (GNOME 46 to 50) | crosses | stays at home until it is closed |
| Start of Weave: "may it capture the input?", GNOME 51 and later, KDE 6.7 and later | at every start | once. "Remember this selection" is ticked already |
| The same question, GNOME 50 and older, KDE before 6.7 | at every start | at every start: their portal cannot save it |
| A screen is plugged in or moved | GNOME and KDE ask again | GNOME 49 and later do not ask. GNOME 46 to 48 ask as before |
| The desktop takes the input back by itself | nobody notices, and the pointer seems lost | it counts as coming home, and the window says why |

**At the update** GNOME and KDE ask as at any start, once. There is nothing to take over: the library saves no permission
for the capture. The file in the folder of lan-mouse, `remote-desktop.token`, belongs to `input-emulation`, for a
computer that *is* driven. It stays as it is.

## What was tried

On GitHub's machines, with a real GNOME Shell without a screen: 46.0 (Ubuntu 24.04), 50.1 (26.04), 51.0 (26.10 in a
container), through the real portal and its real question. The mouse was simulated, 20 rounds for each line.

**How to learn that a button is held:**

| Way | Result |
|---|---|
| libei, after the start | says nothing: 0 of 320 rounds with a held button, on each version. It only tells what changes from then on |
| Something in the portal | nothing in version 1 or 2 |
| Today: ask XWayland for the pointer and for `XdndSelection` | text 40 of 40, file 40 of 40, X11 programs 120 of 120, wrong without a button 0 of 240. **Window, marking, scroll bar of Wayland programs: 0 of 120.** 1 to 2 ms, at most 7 |
| Give back at once, with the drag alive | works: the drag goes on at home 320 of 320 on each version. So a wrong "held" costs a push, never a drag |
| `/dev/input` | needs rights that people do not have |
| An extension of GNOME Shell | has to be installed, and breaks with new versions |
| **The strip** (below) | see below |

**The strip.** A window can only be *entered* by a pointer that nobody holds. So after today's question, we show a
see-through X11 window, 2 pixels wide, along the edge. If the pointer gets in, nothing is held. If not, something is.
GNOME tells it also while we have the input:

| | GNOME 46.0 | GNOME 50.1 | GNOME 51.0 |
|---|---|---|---|
| No button: the pointer got in | 120 of 120 | 120 of 120 | 118 of 120 |
| after | 3 ms, once 20 | 6 to 15 ms, once 25 | 1 ms, **but only after the input was given back** |
| Window, text, file, marking, scroll bar, X11 programs: it got in with the button held | 0 of 320 | 0 of 320 | 0 of 320 |

**The price: an open menu counts as a held button.** While a menu of a program, a menu of GNOME or the overview is open, the
desktop holds the pointer itself, and it never got into the strip: 0 of 120 on each version. Today the pointer crosses
then. With the strip it stays at home until the menu is closed. No way was found to tell the two apart.

A trap: XWayland says "entered" at once from the *old* place of the pointer, so that place is moved 40 pixels inside
first. This moves nothing on the screen.

**The whole program, with a second one as the other computer.** Seven kinds of drag (file, text, window, marking, scroll bar, and
marking and a file in X11 programs), the button let go early (0.08 s at the edge) and late (0.6 s), 10 rounds each, while the hand
goes on pushing every 2 ms. "Hangs": after letting go, home still holds the button until the next click.

| | Crossed with the button held | Hangs | The bare pointer crosses |
|---|---|---|---|
| GNOME 46.0, part 1 alone | **0 of 140** | 1 | 15 of 15, 0.19 s |
| GNOME 46.0, all parts | **0 of 140** | 1 | 15 of 15, 0.19 s |
| GNOME 50.1, today (4 rounds, also at rest) | 24 of 84: each window, marking and scroll bar that was not let go early | 0 | 15 of 15, 0.19 s |
| GNOME 50.1, part 1 alone | **0 of 140** | **0** | 15 of 15, 0.19 s |
| GNOME 50.1, all parts | **0 of 140** | **0** | 15 of 15, 0.19 s |
| GNOME 51.0, today | 30 of 140 | 4, no window | 15 of 15, 0.19 s |
| GNOME 51.0, part 1 alone | 0 of 140 | **10, of them 6 of 20 windows** | 15 of 15, 0.23 s |
| GNOME 51.0, all parts | 0 of 140 | **12, of them 6 of 20 windows** | 15 of 15, 0.23 s |

**GNOME 51.** There the pointer gets into the strip only after the input was given back, so each bare push needs a second touch: 0.04 s
more. Worse, a release that falls into the many short captures seems to get lost, for home and for us, and a window then
sticks to the pointer until the next click. That is worse than a window that crosses and comes home. **So the strip is
off from GNOME 51 on**, by `ShellVersion` of the desktop, which is read once when the capture starts; there it stays as today.
Why the release is lost was not found. The next try: after "held", give back 50 pixels inside, so that there are ten times fewer captures.

**Give back at a place, and the race with the hand.** A file is dragged against the edge, given back with `Release` and a
place, then Escape is injected. The hand goes on pushing every 2 ms:

| Place, speed of the hand | Drag ended, 46.0 / 50.1 / 51.0 | Escape came to us instead | At the edge again after |
|---|---|---|---|
| 1 pixel inside, 4 pixels | 15 / 18 / 13 of 20 | 6 / 3 / 11 | 3 ms |
| 50 pixels inside, 4 pixels | 20 / 20 / 20 | 0 | 26 ms |
| **200 pixels inside, 4 pixels** | **20 / 20 / 20** | **0** | 100 ms |
| 200 pixels inside, 30 pixels | 20 / 20 / 20 | 0 | 14 ms |

`Release` takes 0.5 ms through the portal, at most 1.3. The next crossing and its release worked 300 of 300. Desktops may ignore the
place, by the specification; all three GNOMEs took it. 50 pixels are too few for a fast hand, so it is 200, as in 07c.

## The way

**Our own code for the portal and for the layer shell, in this order; then the library goes.** Release builds of `deskweaved`:

| | Bytes | |
|---|---|---|
| Today | 5,602,776 | the limit is 5,767,168 |
| Part 1, the strip, with the library | 5,611,584 | |
| Own portal, library only for sway | about 5,447,600, calculated from the parts | smaller, but two capture codes, and #59 stays open |
| **Own portal and own layer shell** | **5,505,304** | **97,472 less than today, 3 packages less** (`input-capture`, `tempfile`, `tokio-util`) |

So bytes do not decide about sway: our layer shell takes about 83 KB, the library's 25, probably because the library is built
for size and ours is not yet. It is done last, and parts 1 to 3 are useful without it.

`ashpd` and `reis` become direct dependencies. They are in the tree already, through `input-emulation`. No new package. The git
source of lan-mouse stays in `deny.toml` for `input-emulation`, until the rest of #59.

- **Portal** (GNOME, KDE): one session. `CreateSession2` and `Start` with `persist_mode` if the portal has version 2, else
  `CreateSession`. Barriers from the zones of the portal and `outer_edges` in `crossing.rs`. `reis` reads the input.
  `Release` always carries a place: 1 pixel inside, as today, or what the caller wants.
- **Layer shell** (sway and others): one see-through strip of 1 pixel for each edge. Sway does not let a pointer with a held
  button in, so a held button stays at home by itself: 18 of 18 rounds on Ubuntu 24.04 and on 26.04. Taking, using and giving back
  worked in the same 18. In the first two of the 20 rounds the strip saw no pointer at all; why is not known yet. The order
  matters: sway locks the pointer only for a surface that has the keyboard, so the keyboard comes first, then the lock.
- **What stays**: `sending.rs`, `crossing.rs`, and `Repair` in `wayland_held.rs`, for GNOME without XWayland. On KDE a held button is not
  noticed today, and this plan does not change that.
- Everything runs in the task that polls the capture today. No thread, no task, no timer.

**Refused:** keeping the library and patching it (issue #59; the place in `Release` and the saved permission would both need
a fork); the library for sway only (above); XTest or `/dev/uinput`; asking GNOME Shell over D-Bus (`Eval` is locked).

## The permission

- Version 2 of the portal gives a token at each start. It is good once, so the new one is saved each time: `capture.token` in the data
  folder, mode 0600, written to a new file and renamed. It is good only for this user on this desktop, and is never logged.
- No file, a broken one, or one that the desktop does not know: it asks. We never ask twice in one start.
- "Allow control of other computers" is switched off: the session ends and the file goes. An admin lock counts first, as today.
- Tried on GNOME 51 with xdg-desktop-portal 1.21.1: 3 of 3 starts did not ask, and were ready after 6 to 77 ms. GNOME 46 and
  50: 3 of 3 asked.

## What can go wrong

"Home" means that the pointer and the keyboard are here again, and the other computer lets go of every key and button.

| What happens | Then |
|---|---|
| The desktop ends or restarts | the input socket ends: home. The capture stops with its reason. Starting it again asks, except with a token |
| The portal dies while driving | **the input does not come home by itself.** Its name goes from the bus: we drop the socket (home after 35 ms on 50, 51 ms on 51). GNOME 46 needs more: we end the session at the part of GNOME (`org.freedesktop.impl.portal.Session.Close`), then it is home at once |
| The part of GNOME dies while driving | home after 50 to 57 ms, by the desktop |
| Weave dies while driving | home after 22 to 45 ms, by the desktop |
| Weave stands still while driving | the input stays away, as today. The way out is GNOME's own: Super+Shift+Escape |
| The portal answers late or never | each call has a limit (below). The capture says "the desktop did not answer" and is off |
| The question is not answered | it waits as long as it is on the screen, without work, as today. Switching off ends it |
| The user says no, or closes the session | off, with the reason. Not asked again until it is switched on |
| `Deactivated` that we did not cause (GNOME's emergency keys, lock, a screen that goes) | home, and the next push works |
| A screen comes, goes or moves (`ZonesChanged`) | the old edges are dead. `Disable`, new zones, new barriers, `Enable`: works on GNOME 50 and 51 without a question. On 46 the input is then taken, but no motion comes: if no new input device came within `DEVICE_WAIT`, a new session is made, which asks |
| A screen goes while driving | home, by the desktop, and then as above |
| Locked | `Deactivated`, as above. The strip is gone after 5 s and is no danger: it takes no key |
| Suspended | as a lost link: home. The limits count from the next event on |
| Two edges at once, in a corner | the barrier that the portal names. If it names none, the nearest edge that leads somewhere. Pushes to the other edge do not count until the pointer was given back |
| XWayland does not run | the strip is not asked, and we never start XWayland (95 MB). Today's `Repair` stays: the button that home still holds is let go there |
| XWayland is stuck | no answer in 50 ms: "held", give back, and it is not asked again for a moment, as today |
| A menu or the overview is open | "held": stays at home, see above |
| A wrong "held" | one push is lost, the next one is asked again |

**A button held at each step:**

| When | Then |
|---|---|
| Pressed before the edge | given back at once, the drag goes on. The strip stays while the hand pushes, so further pushes are answered at once, and "entered" tells that the button was let go. GNOME 51: as today |
| Let go while we ask | the pointer gets in, and it crosses. If the release came to us, `Repair` lets go at home. Two rules, as the drag hung in tries without them: a release that is read together with the giving back is not thrown away; and an event counts as "came too early" only if its number is newer than the capture that was given back last |
| Pressed after the input was taken, before it crosses | an ordinary click: given back, as today |
| Pressed on the other side | belongs to the other side until it is let go there, as today |
| Held while a session is made again | the new barriers count from the next touch |

## Limits

All in `edge_input.rs`, next to each other:

| Name | Value | Why |
|---|---|---|
| `INSIDE` | 1 px | giving back, as today |
| `INSIDE_DRAG` | 200 px | for 07c, on GNOME only |
| `LIMIT` | 50 ms | all questions to XWayland. It takes 1 to 4 ms |
| `ENTER` | 35 ms | the pointer gets into the strip with the next picture; 25 ms was the longest |
| `STRIP` | 5 s | the strip stays that long after the last push, then it goes |
| `FREE` | 300 ms | after a late "entered", the next touch is not asked again |
| `WIDE`, `AWAY` | 2 px, 40 px | the strip, and how far the old place of the pointer is put |
| `CALL` | 5 s | each call to the portal but the question |
| `DEVICE_WAIT` | 500 ms | a new input device after new edges, else a new session |
| `EARLY` | 256 | events that came before the portal said "activated". More of them: give back |

A 60 Hz screen draws every 17 ms, but a screen at 30 Hz or a busy computer can take longer than `ENTER`. Then a bare push
is answered with "held", the pointer gets in later, and the next touch crosses, about 0.04 s later.

## Budgets

| | Today | With all parts |
|---|---|---|
| `deskweaved` | 5,602,776 | 5,505,304. No part may need more than 15 KB over the one before |
| At rest: threads, wake-ups in 10 s | 1, 0 | 1, 0 |
| At rest: memory of its own | 844 to 908 KB | 900 to 960 KB |
| The bare pointer crosses | 0.19 s | 0.19 s |

Switched off: no session, no socket, no strip.

## Tests

| What | Where |
|---|---|
| Pure: the edges of 1, 2 and 3 screens and which barrier is which edge; the place to give back at, at each edge and corner; the order "activated" and events, both ways round; a release that is read with the giving back; "entered" before, in and after `ENTER`; the token file: missing, broken, 0600, replaced | `cargo test`, every pull request |
| The strip on X11 (Xvfb): the pointer gets in without a button, not with one | `cargo test`, every pull request that touches `kvm` |
| Sway without a screen: cross, use, give back, held button, a screen that comes and goes | CI, which has sway already |
| A real GNOME Shell 46, 50 and 51 with the real portal: the tables above | by hand, on the branch `try/own-capture` of the fork. 20 to 50 minutes for each version, too slow for each pull request. For every part of this plan, and before a release |
| A real mouse, a touchpad, a locked and a suspended computer, KDE | by hand, from the window |

## The parts

Each is a pull request of its own, and useful alone. Lines without tests.

1. **A held window stays at home (about 190).** The strip, in `wayland_held.rs` (+125), `wayland_capture.rs` (+40, with `ShellVersion`) and
   `edge_input.rs` (+25). The library stays. Only for GNOME up to 50, and only if XWayland runs, which it does while the clipboard is synced.
   Also repaired then: the note "a fault of today" in 07c.
2. **Our own portal capture (about 400).** `edge_portal.rs` (355), the rest in `wayland_capture.rs`. The library is asked only for
   layer shells. Brings the place in `Release`, new edges without a new session, a lost capture that is noticed, and the portal that
   dies. Part 2 of 07c can start after this.
3. **It asks once (about 70).** `CreateSession2`, the token file, and what the window says about it.
4. **Our own layer shell, and the library goes (about 540, and about 250 less).** `edge_layer.rs`. Then `Cargo.toml`, `deny.toml`, `tests/deps.rs` and
   sections 5, 9 and 12 of `docs/architecture.md`.

If part 4 meets a compositor that it cannot serve, parts 1 to 3 stay useful and the library stays for layer shells.

## Not proven yet

- KDE: nothing was tried there. Its source has no check for held buttons at the edge, so a drag there most likely hangs as it did on GNOME.
  Whether the strip works on KDE is the first try to make on a real one.
- The hanging drags on GNOME 51, and one marking in an X11 program on 46 (1 of 20): the cause is not known. The rule with
  `ShellVersion` did not run yet.
- A real mouse, a touchpad, more than 60 Hz, scaled screens, a locked and a suspended computer.
- The rule with `DEVICE_WAIT`: the events behind it were seen (a new device on 50 and 51, none on 46), the rule itself did not run. GNOME 47 to 49 were
  not tried; that 49 is the first one that makes new devices is from its source.
- Hyprland, river, niri, labwc: only sway was tried.
- The session that is ended at the part of GNOME is not in the specification for programs. In a Flatpak it would be refused. Weave is no Flatpak.

## Left out, and why

- `input-emulation`, for being driven: the rest of #59, a plan of its own.
- A held button without XWayland: no way was found. `Repair` stays for it. A held button on KDE: see above.
- Touchpad gestures: the portal does not tell them.
- Fractions of the 200 pixels for small screens: a screen is never that small.

## Sources

- [InputCapture portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.InputCapture.html), versions 1 and 2;
  [libei](https://libinput.pages.freedesktop.org/libei/); [`ashpd`](https://docs.rs/ashpd) 0.13; [`reis`](https://docs.rs/reis) 0.7
- [Layer shell](https://wayland.app/protocols/wlr-layer-shell-unstable-v1), [pointer constraints](https://wayland.app/protocols/pointer-constraints-unstable-v1),
  [relative pointer](https://wayland.app/protocols/relative-pointer-unstable-v1), [the X11 protocol](https://www.x.org/releases/current/doc/xproto/x11protocol.html)
- Read only for the behaviour: Mutter 46 to 51, KWin 6.7, sway 1.11
- The tries: branch `try/own-capture` of the fork `henilptel/deskweave`, runs 51385893851 (questions, race), 51390528507 (the strip on 46 and 50),
  51391695429 (GNOME 51), 51392926706 (what goes wrong), 51400217157 (the whole program, all parts), 51402929517 (part 1 alone, and today on 51), 51396885943 (at rest)
- 04b ("A button held at home"), 07c ("GNOME"), issue #59
