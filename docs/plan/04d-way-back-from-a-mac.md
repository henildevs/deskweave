# 04d: The way back from a Mac at its edge, and easier crossing

## Goal

- A driven Mac gives the pointer back when it is pushed against the edge it came through, as a
  driven Linux computer does. Before, only the keys brought it back.
- Crossing with a touchpad takes one or two strokes, not seconds.

No event tap, permission, process, thread or timer is added. The rest of 04c (a Mac that drives
others, its own injection) is not part of this.

## TwinDesk

At `100434394f6740c200fc1f88b385e0f10cad5e7e`, in `mac-helper/Sources/macshare-helper/`:

| File | What we follow |
|---|---|
| `InjectRelative.swift` | after each injected motion: `checkReturn(to, dx, dy)`, with the place after it and the full motion |
| `Capture.swift`: `checkReturn`, `push` | only the edge that leads back counts; away from it the push ends |
| `Screens.swift`: `isOuterEdge`, `offset` | the desktop ends there: no other display goes on |

## The way back

1. The Mac injects a motion, as before (`apply_ops`).
2. `on_injected` in `sending.rs` runs on every system already: it feeds inward motion to the rules.
   For a motion towards the edge back it now asks the backend where the pointer is (`at_edge`).
3. `kvm/macos.rs` asks macOS for the pointer and the active displays. Both are in points, and so is
   the motion, so Retina needs nothing. They are asked for every motion towards that edge, wherever
   the pointer is, so a display that is moved or unplugged should need nothing either. That is not
   tried on a Mac yet. Neither question needs a permission.
4. `at_outer_edge` in `crossing.rs` answers, without any macOS type: where along the edge the
   pointer is, or that it is not at an outer edge.
5. At the edge, the motion goes to `on_push_back`, like `Captured::Push` on Linux: distance, dwell,
   cooldown, arrival guard, held buttons and the cursor lock are the same code. When it crosses,
   `kvm.return` carries the position. Away from the edge, the push ends.

`core-graphics` 0.25.0 becomes a direct dependency on macOS. `input-emulation` already brings it.

## Easier crossing

| | TwinDesk, 04b | Now |
|---|---|---|
| `RESISTANCE_PX` | 120 | 60 |
| `PUSH_GAP` | 300 ms | 600 ms |
| `DWELL` | 150 ms | 150 ms |

A finger that is lifted and put down again is one push now. A pause
counts as pushing for 50 ms only: with TwinDesk's rule, a flick, a pause and one more pixel would
cross, and the longer `PUSH_GAP` would make that common. The values count on every system and in
both directions.

What depends on `PUSH_GAP`: on Wayland the capture holds the pointer during a push and lets go when
no motion came for that long. A pointer that only touches the edge is now held for up to 600 ms.
A click or a key ends that at once, as before, and now scrolling does, too. On X11 nothing waits for it.

## Tests

- `crossing.rs`: the 04b tests with the new values; leaving the edge ends the push; outer edges
  with displays of different sizes, a gap, an unplugged display, fractions of a point, no display.
- `sending.rs`: injected motion gives the pointer back, with the position; not in the middle, not
  at another edge, not while locked; a display that appears beyond the edge moves the edge.
- `macos.rs`: the pointer is on one of the displays. Only asks, moves nothing.
- `tests/kvm.rs`, `kvm_macos_a_push_at_the_edge_gives_the_pointer_back`: a real daemon on the Intel
  Mac in CI. It moves the pointer, so it needs `DESKWEAVE_TEST_KVM=macos`. It fails
  without the Accessibility permission. It checks the middle, the left, right and bottom edges, and
  the position.

## Known limits

- The Mac does not place the pointer where it came in; it goes on from where it was. A driven
  Wayland computer does the same. Placing it is part of 04c.
- **Gestures** with three and four fingers stay on the computer with the touchpad. The InputCapture
  portal knows keyboard, pointer and touchscreen only, also in version 2, and the pinned
  `input-capture` has no such event. Newer `libei` has gesture events, but the portal does not offer
  them.
- **The permission question on GNOME and KDE** comes each time `kvm send` is turned on or Deskweave
  starts. Remembering
  it needs version 2 of the portal: `xdg-desktop-portal` 1.21.1 and a desktop part that supports it.
  `xdg-desktop-portal-gnome` has that after version 49. Ubuntu 24.04 has 1.18.4 and 46.2. The pinned
  `input-capture` uses the version 1 call and hides the session, so it has to change as well.
