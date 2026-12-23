# 04c: The Mac controls the other computers

Revision 2 (2026-12-23), after a review and two rounds of measuring on macOS 15 and 26 (Intel).

## Goal

Push the pointer over the edge of a Mac, and it goes on at the neighbour, with keyboard, clicks and
scrolling, like from Linux since 04b. Being controlled gets better, too: right modifiers, double
clicks, no stutter of the Mac's own mouse.

Reference: TwinDesk `mac-helper/Sources/macshare-helper/{Capture,Inject,InjectRelative,KeyCodes}.swift`
at the commit in `docs/architecture.md`.

## Three pull requests

| Part | Content | Done when |
|---|---|---|
| 1 | Our own injection instead of `input-emulation`: keys, flags, clicks, scrolling, place of the pointer | a program on the Mac sees our events like those of a Mac keyboard and mouse (CI) |
| 2 | Capture: the push at the edge, driving, coming home, every way it can end | the Mac drives Linux; killing the daemon gives the mouse back (CI); the owner has tried it |
| 3 | Media keys, ISO keyboards, exchange of Control and Command (a switch in the settings), and what the owner's test shows | the owner says it feels right |

Not part of it: moving windows across, gestures, input sources, mouse speed per device.

## What the measurements say

Everything here was the same on both systems, on GitHub's Macs with simulated input.

| Question | Answer |
|---|---|
| Does *Accessibility* alone allow listening and swallowing? | Yes, also for keys |
| Does a tap see our own events? | Yes, with mark, full delta and location |
| How long does an active tap take to create? | 0.15 to 0.22 ms, 2 ms at worst. No growth over 500 times, so it is made for each crossing |
| `kill -9` while the mouse is swallowed, disconnected and hidden? | The system gives everything back at once |
| Can another thread give the mouse back? | Yes: connecting and showing work from any thread |
| What does a callback that hangs do? | The system turns the tap off after about 1.3 s and input flows again |
| The mouse stands still for 0.25 s after a warp? | Yes, unless `CGSetLocalEventsSuppressionInterval(0)` was called |
| Swallowed motion | adds up, and the pointer jumps by it at the next free move, **so coming home always warps** |
| Screen lock key in the session dictionary | missing while unlocked. No dictionary at all: unknown, treated as locked |

Still open, because simulated input skips the hardware's path: whether disconnecting holds the
pointer of a real mouse for a background program. TwinDesk and Lan Mouse rely on it. The owner's
first try answers it. If not: warp back at every motion.

## Part 1: injection

- `kvm/mac_events.rs` decides what to post. It makes no system call and is tested on Linux.
  `kvm/macos.rs` posts it.
- **Keys** by their place, evdev to Mac, from TwinDesk's table. Unknown keys are dropped.
- **Flags** are set on every event from the modifiers that *we* hold, with the bits for left and
  right, and the flags of arrows, function keys and keypad. Without them shortcuts do not match.
- **Pointer:** onto another display if one is there, else it stops at the edge of its own. The delta
  is always the full motion. With a button held it is a drag.
- **Clicks** carry their count (500 ms, 4 points).
- **Scrolling:** 3 lines per notch of 120 units; smooth scrolling in points. Remainders are kept.
- **Unknown position:** the last one that we posted. Nothing panics. A release is always posted.
- Every event carries our mark, so that capture can tell it from the hand of a person here.
- Giving back at the edge stays as in 04d (`at_edge`, asked by the daemon).

## Part 2: capture (`kvm/macos_capture.rs`)

### Threads and data

- One thread with a run loop, only while the capture is open. It alone creates and destroys taps.
- The callback does arithmetic and takes one mutex, which nobody holds across a system call. It puts
  events into one queue (motion is added to motion) and wakes the daemon.
- **State, queue and request number live under that one mutex.** `start` gives the thread a number
  and waits 500 ms at most. The thread sets everything up and then takes the lock: if its number is
  still wanted, it is driving; if not, it undoes everything. A late start can therefore never take
  the mouse away.

### States

| State | Tap | Events |
|---|---|---|
| no neighbour open | none, no thread | |
| home | listens | `mouseMoved` only. A drag never crosses, and keys are never seen |
| driven | listens | motion, clicks, scrolling and keys without our mark: somebody is here. Scrolling that only runs out (momentum) does not count |
| driving | swallows | everything, with gestures |

### Home

At an outer edge (04b's `outer_edges`, tolerance 1.5 points) a move is reported with its delta, its
place and the modifiers. `crossing` decides, as on Linux. Displays are read again when an event comes
and the last reading is older than 500 ms. **No warp at ordinary edges.**

### Driving

`start`, in this order:
1. Refuse with a reason: permission missing, screen locked, another user on the screen, secure input
   on (the keys would go into a password field here).
2. Note the keys that are down. Their releases go to the Mac.
3. Create the swallowing tap at the HID level. Refused: do not cross.
4. Disconnect mouse and pointer, warp to the middle of the display, then hide the pointer.

`stop` and every other way home end in the same function, which runs once per crossing:
1. Read the displays again. Warp to the place where the pointer comes in. **Go on if that fails.**
2. Show, connect.
3. Keep the tap until the keys and buttons pressed while driving are up, 3 s at most, and swallow only
   their releases and repeats. With the permission gone, destroy it at once.

If the thread does not confirm within 500 ms, the daemon itself shows, connects and warps, and closes
the capture with a reason. The hanging tap is turned off by the system.

### Ways home without being asked

| What happens | How it is noticed | When |
|---|---|---|
| the daemon hangs | the callback sees that the oldest unread entry is older than 1.5 s, or 1024 are waiting. It empties the queue and changes the state under one lock, stops swallowing, and the thread goes home. The daemon later learns `Lost` and does not warp again | the next motion |
| the tap is turned off (timeout, user input) | the callback is told | at once |
| lock, other user, secure input, permission, dead tap (`CGEventTapIsEnabled`) | a timer of 2 s, only while driving | 2 s |
| permission taken away | also the notification `com.apple.tcc.access.changed` | at once |
| the link is silent | 04b | 2 s |
| Escape three times, or both Control and both Alt | 04b | at once |
| the daemon is killed | the system | at once |

At home a dead tap is created again every 5 s, only as long as it is dead and the permission is
there. A healthy capture has no timer.

## Permission

- One switch: *Accessibility*. macOS asks once, right after the user turned control on in the window
  (`open(ask)`; `sending.rs` and `service.rs` pass it on). Later starts only check.
- The window says what is missing and where the switch is. No text claims to know why the switch
  cannot be turned on: on a Mac that an organisation manages, the organisation may decide that, and
  Deskweave does not work around it.
- After an update a program without a stable signature may have to be switched off and on again. The
  text says so.

## Files, dependencies, budgets

| File | Change |
|---|---|
| `kvm/mac_events.rs` | new (1): pure, both ways |
| `kvm/macos.rs` | rewritten (1) |
| `kvm/macos_capture.rs` | new (2) |
| `kvm/capture.rs`, `kvm/sending.rs`, `kvm/service.rs`, `features.rs` | the new capture, `open(ask)` (2) |
| `kvm/crossing.rs`, `kvm/x11.rs` | `landing_point` is shared (1) |
| `docs/architecture.md` | the 2 s and 5 s timers and the thread as named exceptions (2) |

- **No new dependency:** `core-graphics` and `core-foundation`, already there, have taps, hiding and
  disconnecting. `input-emulation` leaves the Mac build.
- `unsafe` only in the two macOS files, for calls into the system.
- No limit in `scripts/budget.sh` is raised. Control off: no thread, no change. A neighbour open and
  the mouse resting: one thread, 512 KiB at most, no wake-ups.

## Tests

| Where | What |
|---|---|
| Linux and Mac, unit | key table, flags left and right, repeats, Caps Lock, clicks, scrolling, walking over displays (1); the state machine of the capture with a pretended system: late start, late stop, full queue, hanging daemon, home once only (2) |
| GitHub's Mac, real | our events as a tap in another program sees them (1); a push at the edge crosses, motion and keys arrive at a test peer, coming home puts the pointer at the edge, visible and moving; `kill -9` and a stopped daemon (`SIGSTOP`) while driving give the mouse back (2) |
| the owner's Mac, by hand, from the window | a real mouse and trackpad: does the pointer stand still, is it hidden, does scrolling feel right, do lock and password fields bring the control home |

Tests that swallow input end themselves after 10 s, whatever happens.
