# 04c: The Mac controls the other computers

Revision 3 (2026-12-23), after two reviews and two rounds of measuring on macOS 15 and 26 (Intel).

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
| 3 | Text copied on a driven Mac arrives sooner, media keys, ISO keyboards, exchange of Control and Command (a switch in the settings), and what the owner's test shows | the owner says it feels right |

Not part of it: moving windows across, gestures, input sources, mouse speed per device.

## What the measurements say

Everything here was the same on both systems, on GitHub's Macs with simulated input.

| Question | Answer |
|---|---|
| Does *Accessibility* alone allow listening and swallowing? | Yes, also for keys |
| Does a tap see our own events? | Yes, with mark, full delta and location |
| How long does an active tap take to create? | 0.15 to 0.22 ms, 2 ms at worst. No growth over 500 times, so it is made for each crossing |
| `kill -9` while the mouse is swallowed and hidden? | The system gives both back at once |
| Can another thread give the mouse back? | It can show the pointer. For connecting nothing is proved: disconnecting has no effect on simulated input |
| What does a callback that hangs do? | The system turns the tap off after about 1.3 s and input flows again |
| The mouse stands still for 0.25 s after a warp? | Yes, unless `CGSetLocalEventsSuppressionInterval(0)` was called |
| Swallowed motion | adds up, and the pointer jumps by it at the next free move, **so coming home always warps** |
| Screen lock key in the session dictionary | missing while unlocked. No dictionary at all: unknown, treated as locked |

Still open, because simulated input skips the hardware's path: whether disconnecting holds the
pointer of a real mouse for a background program, whether another thread can connect it again, and
whether a killed program leaves it connected. TwinDesk and Lan Mouse rely on the first. Part 2 does
not depend on that one: it looks where the pointer really is. The owner's try by hand answers all three.

## Part 1: injection

- `kvm/mac_events.rs` decides what to post. It makes no system call and is tested on Linux.
  `kvm/macos.rs` posts it.
- **Keys** by their place, evdev to Mac. The table follows TwinDesk's until issue #59. Unknown keys are dropped.
- **Flags** are set on every event from the modifiers that *we* hold, with the bits for left and
  right, and the flags of arrows, function keys and keypad. Without them shortcuts do not match.
- **Pointer:** onto another display if one is there, else it stops at the edge of its own. The delta
  is always the full motion. With a button held it is a drag.
- **Clicks** carry their count (500 ms, 4 points).
- **Scrolling:** 3 lines per notch of 120 units; smooth scrolling in points. Remainders are kept.
  The computer whose wheel is turned decides the direction, as in TwinDesk: a Mac with natural
  scrolling does not turn it around once more.
- **Held keys:** macOS does not repeat what a program posts. So each repeat of the sender is posted.
- An event that macOS does not create is lost, and the next one counts again. Nothing panics.
- **Permission:** looked at once a second while input arrives. Taken away: input ends with that reason.
- Every event carries our mark, so that capture can tell it from the hand of a person here.
- Giving back at the edge stays as in 04d (`at_edge`, asked by the daemon).

## Part 2: capture (`kvm/mac_core.rs`, `kvm/macos_capture.rs`)

### Who does what

- **There is one tap at a time, and each has a thread of its own**, which only runs a run loop with this
  tap in it. It has no commands and no state of its own. To end both: turn the tap off,
  invalidate its source and wake the loop. A loop without a source ends by itself, and then its thread
  invalidates the tap, when no callback can run any more.
- **Nobody listens to a tap that has ended.** The system may call it once more when the next one drives already, and
  "turned off" would then give the mouse back in the middle of a push. So each tap knows whether it is over.
- **The daemon's thread does everything else, in order:** creating and destroying taps, disconnecting,
  warping, hiding, showing, connecting. No request between threads, so no late start and no answer to
  wait for.
- **The callback** takes one mutex and asks the pure part (`mac_core.rs`, and for *driving* and *leaving*
  `hold_core.rs`, which Windows will share; no system call, tested on Linux) what to do with the event. It wakes the daemon if something was put into the queue, and when
  *leaving* has ended, so that the swallowing tap goes at once. Nobody
  holds the mutex across a system call.
- **The taps are called by us, not through `core-graphics`.** Its tap frees the closure while a callback
  may still run, and its list of event kinds lacks gestures and media keys. So `CGEventTapCreate`,
  `Enable` and `IsEnabled` are declared here, with a number as the kind. The callback gets the address of
  the shared data. The thread owns a share of it for as long as its loop runs.
- Between two calls of `next()` everything may be dropped, and a ping does that every 250 ms. So all
  times (2 s, 3 s, 5 s, 100 ms) are moments kept in the capture, like `release_by` in 04b.

### States of the pure part

| State | Tap | What an event does |
|---|---|---|
| no neighbour open, not driven | none, no thread | |
| home | listens to `mouseMoved` only. A drag never crosses, keys are never seen | a move at an open outer edge is reported, and the first one after it left the edge, which ends a push. |
| driven | listens to all | what does not carry our mark is reported as local use, except scrolling without a distance and scrolling that runs out |
| driving | swallows all, with gestures | reported and swallowed. What was not pressed while driving was down before: its release is reported **and** passes. Media keys that the other computer does not know pass |
| leaving | the same tap | everything passes, except releases and repeats of what was pressed while driving. A new press of the same key passes with its release. Ends when nothing is held, or after 3 s |

- Our own mark passes in every state.
- Queue entries carry their time. Motion is added to waiting motion.
- `watch` never changes *driving* or *leaving*: what it asks for counts afterwards. `close` does
  `stop` first and keeps the tap and the thread until *leaving* has ended, in a task of its own, as `next()`
  is not called any more: the emergency keys close the capture with four keys held.
- `flagsChanged` becomes a press or a release by its key and the bits for left and right. Caps Lock comes
  once for each switch, so it is reported as a press and a release.
- A captured line of a wheel is one notch, 120 units. Smooth scrolling is in points.

### `open`

Permission (`ask` only if the user has just turned it on), `CGSetLocalEventsSuppressionInterval(0)`, and
the property of the window server that lets a program in the background hide the pointer
(`SetsCursorInBackground`, as TwinDesk does). It is private, so it is looked up at run time. Without it
the pointer is not hidden, and everything else works.

### `start`

1. Refuse with a reason: permission, no desktop session on the console, screen locked, secure input (the
   keys would go into a password field here). The window tells it (`lastEnd`).
2. Create the swallowing tap at the HID level. Refused: do not cross. It passes everything for now.
3. Nothing is asked about the keys that are down: a release without a press while driving passes.
4. Under the mutex: empty the queue, the state becomes *driving*. From here on the dead-man counts.
5. **Hold the pointer:** disconnect, hide, warp to the middle of the display. Then look at the state again:
   if it is not *driving* any more, do step 2 of `stop`. The daemon may have been slow, and the callback
   has given the mouse back meanwhile.

While *driving* and motion arrives, the daemon looks at most every 100 ms where the pointer really is. If
it is more than a point away from the middle, it does step 5 again, with its look at the state.

The system counts hiding and showing. One flag says that we have hidden it, and only who clears the flag
shows it, so that two threads never show it twice.

### `stop`

1. Under the mutex: if the state is not *driving*, nothing is left to do. Else it becomes *leaving* and
   the queue is emptied.
2. **Connect first.** Then read the displays, warp to where the pointer comes in, show. Each goes on if
   the one before failed.
3. `next()` removes the swallowing tap when *leaving* has ended.

### Ways home without being asked

| What happens | How it is noticed | When |
|---|---|---|
| the daemon hangs | the callback sees an entry older than 1.5 s, or 1024 entries. It makes the state *leaving*, replaces the queue by `Lost`, lets go of the mutex and does step 2 of `stop` itself, with the edge and position of the last push. A later `stop` finds nothing to do | the next event |
| lock, also after sleep, other user, secure input, permission, dead tap | the daemon looks every 2 s, only while driving. The system does not reliably tell a tap that it was turned off | 2 s |
| the link is silent, or Deskweave is stopped on the other computer | 04b | 2 s |
| Control, Option, Command and Escape, or Right Option twice | 04b | at once |
| the daemon is killed or crashes | the system gives input and pointer back (measured); connecting is still open | at once |

**Known limit:** a daemon that is stopped as a whole (`SIGSTOP`) cannot show the pointer again. The system
turns its tap off after about 1.3 s, and ending the program gives the rest back.

At home a dead tap would only mean that nothing crosses any more. It is looked at when the system tells
that it was turned off, with each `watch` and with each question for the status, and made again. If it
cannot be made, the capture has failed, and the status says why. A capture at home has no timer.

## Part 3: keys and clipboard

- **Clipboard:** macOS does not tell that something was copied, so Deskweave looks. While another
  computer drives this Mac it looks every 100 ms, once more within 100 ms when that ends, and else every
  500 ms. A changed clipboard is read 20 ms later, because some programs mark a secret text only after writing it. The
  part for mouse and keyboard says "driven" through a value that the daemon owns; the clipboard waits for it
  without a timer of its own. The other systems do not look at all.
- **Media keys** are no ordinary keys on a Mac, but system-defined events (kind 14, subtype 8) with the key,
  its state and the repeat in one number. Volume, mute, play, next, previous and brightness go both
  ways. A key that is not among them, such as the one that ejects, stays on the Mac whose
  keyboard it is. Only AppKit reads and makes these events in a documented way, so it is called through
  `objc2`, which the clipboard uses already. In the capture that happens for kind 14 only.
- **ISO keyboards:** the key left of 1 and the one left of Z have each other's number (0x0A and 0x32).
  `by_place` turns them around, for these two keys only.
  - *Driving:* each event names the type of its keyboard, so two different keyboards work at the same time.
  - *Driven:* macOS writes a keyboard type into the events that we make, and programs choose the
    character by it. So the same type decides which number we post, and both always agree.
  - *Tested on GitHub's Mac:* the type in the event decides, and ANSI and ISO are told apart.
  - *Needs a try by hand:* which type macOS assumes when several keyboards are connected or none is, and
    whether it changes while Deskweave runs; and on macOS 13 to 15, as GitHub's Mac has 26.
- **Control and Command change places** (`kvm.swapControl`, off): left and right each, on Linux Control and
  Super. It counts on the computer that is controlled, for what it receives, on the way to
  whatever injects. So the emergency keys and Right Alt twice, which the other side watches, do not
  change. If the switch changes while something is held, all of it is let go first, as it was pressed.

## Permission

- One switch: *Accessibility*. macOS asks once, right after the user turned control on in the window
  (`open(ask)`; `sending.rs` and `service.rs` pass it on). Later starts only check.
- The window says what is missing and where the switch is. No text claims to know why the switch
  cannot be turned on: on a Mac that an organisation manages, the organisation may decide that, and
  Deskweave does not work around it.
- Given later: a question for the status opens the capture again, too, like the injection in part 1.
- After an update a program without a stable signature may have to be switched off and on again. The
  text says so.

## Files, dependencies, budgets

| File | Change |
|---|---|
| `kvm/mac_events.rs` | new (1): pure, both ways |
| `kvm/macos.rs` | rewritten (1) |
| `kvm/mac_core.rs` | new (2): what the capture does with an event, pure. Since 19h0 the rules of *driving* and *leaving* are in `kvm/hold_core.rs` |
| `kvm/macos_capture.rs` | new (2): taps, thread, system calls |
| `kvm/capture.rs`, `kvm/sending.rs`, `kvm/service.rs`, `features.rs` | the new capture, `open(ask)` (2) |
| `kvm/crossing.rs`, `kvm/x11.rs` | `landing_point` is shared (1) |
| `docs/architecture.md` | the thread as a named exception (2). The 2 s timer runs only while driving |

- **No new dependency:** `core-graphics` and `core-foundation`, already there, have hiding and
  disconnecting; the taps are declared here. `input-emulation` leaves the Mac build.
- `unsafe` only in the two macOS files, for calls into the system.
- No limit in `scripts/budget.sh` is raised. Control off: no thread, no change. A neighbour open and
  the mouse resting: one thread, 512 KiB at most, no wake-ups.

## Tests

| Where | What |
|---|---|
| Linux and Mac, unit | key table, flags left and right, repeats, Caps Lock, clicks, scrolling, walking over displays (1); the pure part of the capture: each state with each kind of event, keys held at the crossing and at coming home, full and old queue, home once only (2); media keys and ISO places both ways, the exchange with a key held, how often the clipboard is looked at (3) |
| GitHub's Mac, real | our events as a tap in another program sees them (1); a push at the edge crosses, motion and keys arrive at a test peer, coming home puts the pointer at the edge, visible; `kill -9` while driving and a daemon thread that hangs give the mouse back; 150 crossings under steady motion, the pointer hidden and visible again each time; what the other computer moves here is no use of the mouse here, and the mouse here takes it back; a tap that is turned off, and a key held when the capture closes; how a listening tap behaves whose loop stands still (2); a media key is made, read back and caught, the keyboard type decides about the two ISO keys, ten texts copied one after the other while driven take less than 3 s (3) |
| the owner's Mac, by hand, from the window | a real mouse and trackpad: does the pointer stand still, is it hidden, does scrolling feel right, does it move again after coming home, do lock and password fields bring the control home, and does it work again after the permission was taken away and given back or the screen was locked. Media keys both ways, and the keys left of 1 and left of Z on an ISO keyboard (3). Only after all that works: the daemon killed while driving, and its thread made to hang. The way out if anything goes wrong: stop Deskweave on the other computer, and the Mac has its mouse back after 2 s |

A test that fails drops its daemon or its capture, and with it the taps, so the runner has its mouse back.
