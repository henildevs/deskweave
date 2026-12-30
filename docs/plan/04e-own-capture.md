# 04e: Our own capture on Wayland, and a held button that stays at home

> **Built**, all three parts. "Today" and "the library" mean the time before [04g](04g-own-capture-everywhere.md): since then
> Wayland goes through our own code only, and the library is gone. GNOME 45 and 47 cannot go over the edge any more.

## Goal

- With a held button the pointer stays at home on GNOME, as on X11 and on a Mac: also while a window is moved, text is
  marked or a scroll bar is pulled. On the versions of GNOME that were tried, see "Versions".
- The pointer can be given back 200 pixels inside the edge. Part 2 of 07c needs that to end a drag.
- The capture through the portal is our own code on GNOME, a step of issue #59.

Nothing is copied, translated or reworded from lan-mouse, TwinDesk, Deskflow or another GPL project. We follow the
specifications of the portal and of libei, and the documents of `ashpd` and `reis` (MIT). The head of `wayland_capture.rs` says
"Derived from TwinDesk". That is true for what is in it today, the rules of a push and of coming home, and it stays until #59
writes them anew. The strip and `edge_portal.rs` are our own and carry no such line.

## What people see

Only while XWayland runs, the part of GNOME for older programs. It does whenever Weave syncs the clipboard, or any older
program is open. Without it everything stays as today.

| | Before | After |
|---|---|---|
| Drag a file or a text to the edge (GNOME) | stays at home | the same |
| Drag a window, mark text, pull a scroll bar in a Wayland program to the edge | the pointer crosses with the button held, and comes home by itself when it is let go | stays at home, and the drag goes on as if nothing had happened |
| The same on GNOME 51 and on versions that were not tried | crosses, as above | the same as before |
| The bare pointer crosses | after 0.19 s | the same |
| The bare pointer, while a menu or the overview of GNOME is open | crosses | stays at home until it is closed. Decided: that is fine |
| Start of Weave: "may it capture the input?", GNOME from 51.2 on | at every start, and after each lock | from part 3 on once. "Remember this selection" is ticked already |
| The same question, GNOME up to 51.1 | at every start | at every start: up to 50 its portal cannot save it, and 51.0 and 51.1 keep the library |
| A screen is plugged in or moved, or the other computer goes to another edge (GNOME) | GNOME asks again | from part 2 on, 50 and 51.2 do not ask. 46 to 49 ask as before |
| Two screens of different height, GNOME | only the farthest screen has an edge | from part 2 on each place where the desktop ends |
| The desktop takes the input back by itself (GNOME) | nobody notices, and the pointer seems lost | from part 2 on it counts as coming home, and the window says why |
| KDE, sway, Hyprland and others | | nothing changes |

**At the update** GNOME asks as at any start, once. There is nothing to take over: the library saves no permission
for the capture. The file in the folder of lan-mouse, `remote-desktop.token`, belongs to `input-emulation`, for a
computer that *is* driven. It stays as it is.

## What was tried

On GitHub's machines, with a real GNOME Shell without a screen: 46.0 (Ubuntu 24.04), 47.0 (24.10), 48.7 (Debian 13),
49.0 (25.10), 50.1 (26.04), 51.0 (26.10), through the real portal and its real question. The mouse was simulated.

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
see-through X11 window, 6 pixels wide, along the edge. If the pointer gets in, nothing is held. If not, something is.
GNOME tells it also while we have the input:

| | GNOME 46.0 | GNOME 50.1 | GNOME 51.0 |
|---|---|---|---|
| No button: the pointer got in | 120 of 120 | 120 of 120 | 118 of 120 |
| after | 3 ms, once 20 | 6 to 15 ms, once 25 | 1 ms, **but only after the input was given back** |
| Window, text, file, marking, scroll bar, X11 programs: it got in with the button held | 0 of 320 | 0 of 320 | 0 of 320 |

**The price: an open menu counts as a held button.** While a menu of a program, a menu of GNOME or the overview is open, the
desktop holds the pointer itself, and it never got into the strip: 0 of 120 on each version. Today the pointer crosses
then. With the strip it stays at home until the menu is closed. No way was found to tell the two apart.

A trap: XWayland says "entered" at once from the *old* place of the pointer. With two unequal screens a strip also lies
in the middle of the desktop. So if that old place is within 40 pixels of any strip:

- A button is held in an X11 program: nothing is moved, or the program would see it. It keeps the pointer, so nothing "enters".
- Else XWayland is told another place, the middle of a screen. This moves nothing on the screen.
- That place is counted from our own window, which is never shown. Counted from the whole desktop, a program that hides the
  cursor, a film or a game over the whole screen, made XWayland hold on to the real pointer, and it could not leave the edge any
  more: seen on GNOME 46 and 50. Counted from our window, it crossed 40 of 40 times on each, also after 2.6 s at rest. An X11
  program under the pointer may see it jump to the middle at any push at the edge: a hover or the controls of a film may flash,
  nothing is clicked. If somebody counts from the whole desktop again, only the tries on GNOME notice it, not the test on Xvfb.
- An X11 window at the old place says nothing about what is held: a Wayland window may lie over it. With "no strip there",
  marked text in such a window crossed 12 of 12 times after the pointer had crossed once and come home. Now 0 of 12, on GNOME 46 and 50.

**The whole program, with a second one as the other computer.** Seven kinds of drag (file, text, window, marking, scroll bar, and
marking and a file in X11 programs), the button let go early (0.08 s at the edge) and late (0.6 s), 10 rounds each, while the hand
goes on pushing every 2 ms until 0.1 s after that. "Hangs": after letting go, home still holds the button until the next click. The bare pointer
crossed 15 of 15 times after 0.19 s in each line.

| GNOME | | Crossed with the button held | Hangs |
|---|---|---|---|
| 46.0 | today | 30 of 140: each window, marking and scroll bar that was let go late | 0 |
| 46.0 | **part 1** | **0 of 140** | 0 |
| 47.0 | **part 1** | **0 of 140** | 0 |
| 48.7 | today | 30 of 140 | 0 |
| 48.7 | **part 1** | **0 of 140** | 3, marking in an X11 program |
| 49.0 | **part 1** | **0 of 140** | 0 |
| 50.1 | today (4 rounds, also at rest) | 24 of 84 | 0 |
| 50.1 | **part 1** | **0 of 140** | 0 |
| 46.0 | **part 2** | **0 of 420** | 3, marking in an X11 program |
| 50.1 | **part 2** | **0 of 420** | 0 |
| 51.0 | today, and part 1, which shows no strip there | 30 of 140 | 4, no window |
| 51.0 | part 1, if it did show the strip | 0 of 140 | 10, of them 6 of 20 windows |
| 51.0 | our own portal capture, without the strip | 30 of 140 | **19: files and texts** |

**Versions.** The strip is shown only by a version that was tried: 46, 47, 48, 49 and 50. Mutter writes its version on a window of its own
(`_MUTTER_VERSION`), and that is read in the same question to XWayland, so it needs no other wait. Unknown, unreadable or late: as today.

**GNOME 51.** The pointer gets into the strip only after the input was given back, and a release that falls into the many short
captures seems to get lost, for home and for us. A window then sticks to the pointer until the next click. That is worse than a
window that crosses and comes home. The last line shows that the strip is not alone to blame: our own capture gives back faster than the
library, and loses more. The cause was not found, so 51.0 keeps the library.

**Tried again on GNOME 51.2** (25 December, Fedora 45: GNOME Shell and Mutter 51.2; Ubuntu 26.10 still has 51.0). The same drags, part 2 opened for 51.
Files out of an X11 program are counted apart: home does not know that they hang, only the next click drops them.

| GNOME | | Crossed with the button held | Hangs | Files of an X11 program that hang |
|---|---|---|---|---|
| 51.0 | today | 30 of 140 | 4 of 140 | 7 of 20 |
| 51.0 | part 2, no strip | 30 of 140 | 9 of 140 | 4 of 20 |
| 51.2 | today | 60 of 280 | 8 of 280 | 7 of 40 |
| 51.2 | **part 2, no strip** | 90 of 420 | **6 of 420**: 4 files, 2 texts | **14 of 60** |
| 51.2 | part 2 with the strip | 0 of 140 | 10 of 140, of them 2 windows | 5 of 20 |
| 51.0, 51.2 | no Weave at all, let go at the edge and in the middle | | 0 of 80 files, 0 of 80 texts, 0 of 40 windows on each | 0 of 80 on each |

51.2 is not the repair, but its part 2 loses no more than today's way there, and with a held button both cross equally often (21 of 100). No marking and no scroll bar hung.
**So part 2 is used from 51.2 on, without the strip**: the library stops the whole mouse part while GNOME asks for a new edge, its edge is dead afterwards, and it asks at each start.
51.0, and 51.1, which nobody tried, keep the library. 52 does, too, until somebody has tried it.
**A lead:** in each run with a
capture Mutter wrote 20,000 to 29,000 times that a program may not get the pointer while the pointer is hidden (`meta_wayland_pointer_set_focus`). 51 hides it
while the input is captured (Mutter !5113). A release that falls into such a moment would find no program. Not proven.

**Unusual places**, with part 1, 5 rounds each for the bare pointer, a window and marked text:

| | GNOME 46 | GNOME 50 |
|---|---|---|
| Screen at 125, 200 and 300 percent, edge at the right | all cross, none held crosses | the same, also if X11 programs draw at the full size. Once 0.04 s later |
| 125 percent, edge at the bottom | the same | not tried |
| Two screens, the second one lower and to the right; edge of the second one | the same | the same |
| The same, upper and lower part of the first one, where the desktop ends too | **nothing crosses, today neither**: the library has no edge there | the same. With our own capture and the strip: all cross, none held crosses |
| Full screen; edge at the top, over the top bar | all cross, none held crosses | the same |
| The clock in the top bar opens by a click at its upper pixels, right after coming home | 5 of 5 | 5 of 5 |
| Edge at the left, over the dock of Ubuntu | all cross, none held crosses | not tried |
| The hot corner, if the corner belongs to an edge that leads somewhere | either the corner or the crossing wins, by chance, for as long as the session lasts. Today the same | the same |
| A click at the edge right after marked text was let go, after 0, 5, 20 and 100 ms | 12 of 12 arrive | 12 of 12 |
| Weave stands still (`SIGSTOP`) while the strip is shown: 3 clicks in the last pixels, 8 pixels inside, far away | 0, 3, 3 arrive | 0, 3, 3 |

**A hand that stops, lets go and is gone at once.** While somebody pushes against the edge, the input comes to us and goes back many
times a second. A release that falls into that is lost for home, so `Repair` gets the input once more and lets go. In the tables
above the hand did not leave the edge for half a second after letting go. If it does, part 1 found a gap on GNOME 46: `Repair` tried again only after 0.1 s, and the
hand had left the edge. So it now tries again after 10, 20, 35, 55 and 95 ms, and reaches further each time. 10 rounds each:

| The hand, right after letting go | Window hangs, GNOME 46, before that change | After it | GNOME 50 |
|---|---|---|---|
| speeds up as a hand does, at once / after 20 ms | 2 / 2 of 10 | 0 / 0 | 0 / 0 |
| is 500 pixels away in one step, at once / after 20 ms / after 100 ms, which no hand does | 2 / 3 / 0 of 10 | 0 / 0 / 0 | 0 / 0 / 0 |

For GNOME 51, where drags hang, one thing is still to be tried in part 2: when the strip says "held", the edges are switched off
(`Disable`) until the pointer gets in or the strip goes. Then no release can fall into a capture. It is not for 46 to 50: after
`Disable` and `Enable`, GNOME 46 takes the input but sends no motion. And the library asks again for each change.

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

**Part 1: the strip, with today's library. Then our own code for the portal, on GNOME only.** For all others the library stays: KDE,
sway, and Hyprland, which goes through its own portal or the layer shell, as the library chooses today. Release builds of `deskweaved`:

| | Bytes | Under the limit of 5,767,168 |
|---|---|---|
| Today | 5,611,560 | 155,608 |
| **Part 1, the strip** | **5,625,872** | **141,296** |
| **Part 2, own portal on GNOME, library for all others** | **5,371,728**; the same day without it 5,295,456, as `ring` alone is built for speed now | **395,440** |
| Later, when KDE has been tried with our own part and the library's portal part goes | about 5,030,000, calculated | 735,000 |
| At the end of #59, own layer shell too | about 5,110,000, calculated | 655,000 |

Our own portal part takes 76 KB while both are there, the library's 331 KB.

`zbus`, which the daemon has for its notifications, talks to the portal, and `reis` reads the input. That is half the size
that was calculated with `ashpd`. Both are in the tree already, through `input-emulation`. No new package.

- **Portal, on GNOME 46, 48 to 50 and 51 from 51.2 on**: one session. Barriers from the zones of the portal and `outer_edges` in `crossing.rs`, which also
  finds the edges of unequal screens. `Release` always carries a place: 1 pixel inside, as today, or what the caller wants.
- **Nothing gets cut off.** The daemon asks for the next event in a `select!`, and each packet, command or tick drops that question
  half way. So the step that is not answered yet, its limit and the message that is not sent yet lie in the struct. `next()` only
  reads and goes on where it was.
- **New edges or screens**: on GNOME 50 and 51 the edges are set again on the same session. On 46 to 49 no motion comes after that, so the
  capture is opened anew, as today. On 46, if GNOME ended a capture itself, as when a screen goes, the edges are only switched off, and that comes 10 s after somebody
  uses the mouse or the keyboard again (`Wait` in `edge_portal.rs`): GNOME tells it through `org.gnome.Mutter.IdleMonitor`, without a permission. An edge that is not wanted any more stays until then and gives back what it takes.
- **`Release` that fails** must never leave the pointer away. After `RELEASE`, or an error, the socket of the input is dropped and
  the session closed at the part of GNOME, as if the portal were dead (see below). The capture is off then, with its reason. It is
  not opened again by itself, as that would ask.
- **What stays**: `sending.rs`, `crossing.rs`, and `Repair` in `wayland_capture.rs`, for GNOME without XWayland. On KDE a held button is not
  noticed today, and this plan does not change that.
- Everything runs in the task that polls the capture today. No thread, no task at rest, no timer.

**If the strip never works on some computer**, every push would count as held and nothing would cross. So:

- After 3 strips in a row that the pointer did not get into, none is shown any more, and all is as today.
- Until the pointer got in once, a strip goes after 1 s even if the hand pushes on. So whoever pushes on is through after about 2 s.
- Once it has worked, 10 misses in a row are needed, and a strip stays while the hand pushes: windows are dragged to an edge and back.
  A push that goes on counts as one more miss every 5 s, also around a corner.
- The count starts again when the pointer gets in, or when a release comes to us without a press, so a button was held after all.
  Where the pointer never got in, the second one counts only once: else a strip that does not work would close the edge
  for 2 s after each drag. "No button was ever seen", the first idea, does not help: a drag that goes back into the
  screen is never seen either, and three of them would have switched it off for good.

A strip answers only for its own edge. A push at another edge is asked anew.

**Refused:** patching the library (issue #59; the place in `Release` and the saved permission would both need
a fork); XTest or `/dev/uinput`; asking GNOME Shell over D-Bus (`Eval` is locked). **Postponed to #59:** our own layer shell for sway. A
prototype worked in 18 of 20 rounds, and bytes are no reason for it: it takes 83 KB, the library's 25.

## The permission

- Version 2 of the portal gives a token at each start. By the documents of the portal it is good once, so the new one is saved each time (on GNOME 51.2 the same one came each time): `capture.token` in the data
  folder, mode 0600, written to a new file and renamed. It is good only for this user on this desktop, and is never logged.
- No file, a broken one, or one that the desktop does not know: it asks. We never ask twice in one start. After a "no", or if nothing new comes, the file is emptied, also if there was none.
  So Weave knows afterwards that somebody said no, and does not ask again after a lock when another computer comes in. It asks when one of the two is allowed again, or at the next start.
- Nobody may be controlled from here, and nobody may control this computer: the session ends and the file is emptied. It is looked at again after each
  answer of the desktop, which may come when the right is gone already, and at each start, also when an administrator has locked both. A pause keeps it. Whoever is only controlled
  needs a capture, too, for the way home, so it stays while one of the two is allowed. The permission to be controlled (`kvm-restore-token`) goes the same way with `be-controlled`.
- **The session ends.** GNOME does not say why, and another one would begin without a question. So the rule is that of plan 04f, step 2: Weave asks GNOME for
  0.7 s whether the screen is locked. If it is, the capture begins again when it is unlocked, by itself: Weave waits for GNOME's word (`ActiveChanged`), without a
  timer. If it is not, somebody stopped it, and it stays off until one of the two is allowed again or Weave starts again. Another setting does not begin it, but the end of a pause does.
- Without a saved permission it stays off after a lock, too. GNOME would ask after each lock, and nobody has asked for that.
- Weave that starts at a locked screen waits for the unlock, as GNOME would refuse. If the lock comes while it opens, GNOME refuses or its portal ends. So after each failure Weave asks for 0.7 s
  over a new connection whether the screen is locked. If it is, nobody has said no: the permission stays, and it begins again at the unlock.
- Tried on GNOME 51 with xdg-desktop-portal 1.21.1: 3 of 3 starts did not ask, and were ready after 6 to 77 ms. GNOME 46 and
  50: 3 of 3 asked.

**Tried with part 3 on GNOME 51.2** (Fedora 45, the real portal, the real lock screen of GNOME Shell with a pretended login manager; no password, as nobody can type one there):

| | Questions | Then |
|---|---|---|
| First start | 1 | the bare pointer crosses after 191 ms |
| Weave starts again, 6 times | **0** | the same |
| Locked and unlocked, 6 times, and 4 times with the pointer on the other computer | **0** | off while locked, also after another setting. After the unlock it begins by itself |
| Weave starts at the locked screen, 4 times, and it is unlocked | **0** | the same |
| Somebody comes in through each edge, 15 times | **0** | the mouse part answers within 3 ms |
| GNOME's own "Stop" in the bar, while the pointer is on the other computer | **0** | home at once, and it stays off: after another setting and after a lock, too. Allowed again: back, without a question |
| GNOME's part behind the portal is killed | **0** | the same: it looks like a stop |
| GNOME does not know the permission | 1 | "no": off, the file is empty. Allowed again: it asks once more |
| Locked 10 to 60 ms after Weave starts, 20 times | 1 after the unlock | the lock broke the start off, and the portal knew the permission no more. Before the repair it stayed off as if somebody had said no |
| Locked 0 to 50 ms after an unlock, 12 times | 0, or 1 of the portal | back each time |
| A "no", then a lock, and the other computer comes in, 2 times | 0 | the "no" stays |
| The question is answered when both rights are gone, 2 times | 1 | nothing is saved, also after a restart |
| `control` is taken away, then `be-controlled` too | 0 | the capture ends; the permission goes with the second one |
| Locked 2 to 30 ms after Weave starts, unlocked, and the other computer comes in, 14 times | 0 or 1 | it comes in each time: 12 times at the first push, 2 times at the next one, after GNOME's question |
| The height at the edge, both ways, 16 times: after a start, after a lock (6), after somebody came in through a new edge (6) | **0** | right to 0.001 of the edge |

GNOME shows the capture in its bar only while the pointer is away. In between, "Stop" there ends only the control of this computer.
If the lock comes within the first 0.1 s of a start, GNOME can leave a question about the control on the screen that belongs to nothing any more. Who answers that one ends GNOME's part of the
portal, and the capture stays off as after a stop by hand. That is GNOME's error, and rare.
Runs 51833589900, 51834498673, 51835593714, 51836303941, 51848103702, 51849744001, 51851886070 and 51854848507 of the fork.

**The right edge beside GNOME's top bar (GNOME 46, 50.6 and 51.2).** GNOME Shell has a line of its own at the same place as our edge, as high as the bar, and which of the two counts is a draw at each start: beside the bar, nothing went over after 60 of 115 starts.
Below the bar it always goes over (125 of 125). Setting the edges again only draws again, and setting each one 64 times costs GNOME too much for each step of the mouse, so nothing was changed (runs 51858026330 and 51861578449).

**Two screens, and somebody comes in.** GNOME stops the pointer at each of our edges on its straight way to where it comes in, also at a piece of edge of the other screen: up to 60 % too low, and on the wrong screen (72 of 108 tries, from
four places on the other screen). Now the input is given back at the place where it was going: 108 of 108 right, on 46, 50.6 and 51.2. Run 51859633861.

**How often it asks, tried with part 2.** Here each new session asks. "Library" is today's way:

| | Library, 46 / 48 / 49 / 50 | Part 2, 46 / 48 / 49 / 50 |
|---|---|---|
| Sending is switched on, or Weave starts | 1 | 1 |
| The other computer moves to another edge | 1 / 1 / 1 / 1 | 1 / 1 / 1 / **0** |
| A second screen goes | 1 / 2 / 2 / 2 | 1 / 1 / 1 / **0** |
| It comes back | 1 / 2 / 2 / 2 | 1 / 1 / 1 / **0** |
| Locked and unlocked | - / - / 1 / 1 | 1 / 1 / 1 / 1 |
| The part of GNOME ends | - / - / 1 / 1 | 1 / 1 / 1 / 1 |
| GNOME's emergency keys (Super+Shift+Escape) | 0 on 46, but **the edge stays dead** | 1 / 1 / 1 / **0** |
| The portal hangs or ends while driving | **never comes home** | home; asks once, when control is allowed again |
| The part of GNOME hangs while driving | **never comes home** (46) | 46 and 48: home only with GNOME's own keys; 49 and 50: home. Asks once, when control is allowed again |

"-": not tried. Locked means here that GNOME's remote control was barred for a second, which is what its lock screen does.

## What can go wrong

"Home" means that the pointer and the keyboard are here again, and the other computer lets go of every key and button.
With the library (all of part 1, and later all but GNOME) it stays as today.

| What happens | Then |
|---|---|
| The desktop ends or restarts | the input socket ends: home. The capture stops with its reason. Starting it again asks, except with a token |
| The portal dies while driving | **the input does not come home by itself.** Its name goes from the bus: we drop the socket (home after 35 to 56 ms on 50). GNOME 46 needs more: we end the session at the part of GNOME (`org.freedesktop.impl.portal.Session.Close`), then it is home, after 59 to 66 ms (48: 51 ms) |
| **The portal hangs while driving** | nothing tells us, and it does not matter until we need it. `Release` then has no answer after 1 s: the same as a dead portal, socket dropped and session ended. The input was home after 1.2 s on GNOME 49 and 50, and after 2.2 s on 46 and 48, which wait for the end of the session |
| The part of GNOME dies while driving | home after 50 to 57 ms, by the desktop |
| **The part of GNOME hangs** | the portal answers `Release` all the same, so the answer counts for nothing: the input is home when GNOME stops sending it to us. If it does not within 1 s, the socket is dropped. On GNOME 49 and 50 that ends it: home after 1.0 s. **On 46 and 48 it does not, and the mouse does not come back by itself**, as with the library. GNOME's own keys (Super+Shift+Escape) bring it back in 25 ms, so a pop-up and the reason say that. Ending that program would do it, too, but it is not ours |
| Weave dies while driving | home after 22 to 45 ms, by the desktop |
| Weave stands still while driving | the input stays away, as today. The way out is GNOME's own: Super+Shift+Escape |
| Weave stands still while the strip is shown | the last 6 pixels of that edge take the clicks until Weave goes on or ends. All else works, and the held button is let go at home |
| Weave dies while the strip is shown | the X server takes the strip away with the connection |
| XWayland ends while the strip is shown | the strip counts for nothing any more, and the next push is asked anew |
| The portal answers late or never, not driving | each call has a limit (below). The capture says "the desktop did not answer" and is off |
| The daemon does something else in the middle of a call to the portal | the call lies in the struct and goes on with the next question |
| The question is not answered | it waits as long as it is on the screen, without work, as today. Switching off ends it |
| The part of GNOME was restarted | it has its name on the bus before it can do anything, and the first session would be refused. So it is asked until it answers, at most 2 s |
| The user says no | off, with the reason. Not asked again until it is switched on |
| The user ends the session in the top bar | the same as a lock, so the desktop should ask again at once, as today. Not tried. From 51.2 on it stays off, tried |
| `Deactivated` that we did not cause (GNOME's emergency keys, a screen that goes) | home at once. GNOME has dropped all barriers then, without a word: they are set again on 50, and before that a new session is made, which asks |
| A screen comes, goes or moves (`ZonesChanged`) | the old edges are dead. New zones, new barriers, `Enable`: works on GNOME 50 without a question. On 46 to 49 the input is then taken, but no motion comes, so a new session is made, which asks, as today. GNOME 46 does not say `ZonesChanged` at all: there the input device that goes is the sign |
| A screen goes while driving | home, by the desktop, and then as above |
| Locked | GNOME ends the session: home at once. It is opened anew, which asks once, as today; from 51.2 on when it is unlocked, without a question. The strip is gone after 1 s and takes no key |
| Suspended | as a lost link: home. The limits count from the next event on |
| Two edges at once, in a corner | the barrier that the portal names. It always did, 73 of 73 times. Pushes to the other edge do not count until the pointer was given back |
| XWayland does not run | no strip, and we never start XWayland (95 MB). Today's `Repair` stays: the button that home still holds is let go there |
| XWayland is stuck | no answer in 50 ms: "held", give back, and it is not asked again for 5 s, as today |
| XWayland is slow and shows the strip late | nobody waits for it any more: it goes as soon as it is there |
| The strip never works | see above: after three tries as today |
| A menu or the overview is open | "held": stays at home. Decided: that is fine |
| A wrong "held" | one push is lost. The strip tells when the pointer gets in, and the next push is not asked |

**A button held at each step:**

| When | Then |
|---|---|
| Pressed before the edge | given back at once, the drag goes on. The strip stays for a moment, so further pushes are answered at once, and "entered" tells that the button was let go |
| Let go while we ask | the pointer gets in, and it crosses. If the release came to us, `Repair` lets go at home. Two rules for part 2, as the drag hung in tries without them: a release that is read together with the giving back is not thrown away; and an event counts as "came too early" only if its number is newer than the capture that was given back last |
| A file or text is let go at the edge | an ordinary drop there. No strip is shown for them: today's question answers first |
| Clicked at the edge right after letting go | the pointer gets into the strip, which goes. All clicks arrived, also at once |
| Pressed after the input was taken, before it crosses | an ordinary click: given back, as today |
| Pressed on the other side | belongs to the other side until it is let go there, as today |
| Held while a session is made again | the new barriers count from the next touch |

**For 07c.** Its question "is a file dragged, and which?" must come before "held" is answered, because "held" gives the pointer back and
the push is over. So part 2 of 07c asks for the list first; a file that may cross then crosses, and all else is "held" as here.
Nothing in part 1 stands in the way: files and texts are known from today's question, before any strip.

## Limits

| Name | Value | Why |
|---|---|---|
| `LIMIT` | 50 ms | all questions to XWayland. They take 1 to 7 ms |
| `ENTER` | 35 ms | the pointer gets into the strip with the next picture or two; 25 ms was the longest |
| `STRIP` | 1 s | the strip stays that long; once it has worked, that long after the last push |
| `FREE` | 300 ms | after a late "entered", the next touch is not asked again |
| `THICK`, `AWAY` | 6 px, 40 px | the strip: 2 pixels at a scale of 300 percent. And how far from it the old place of the pointer must be |
| `TRIED` | 46 to 50 | the versions with a strip |
| 3 and 10, `STEADY` | 5 s | misses in a row, before and after it has worked once. A push that goes on counts every 5 s |
| `TAKES` | 4 to 64 px, in 195 ms | how far and how often `Repair` reaches for the edge |
| Part 2: `INSIDE` | 1 px | giving back, as today. 07c will want 200 |
| Part 2: `CALL` | 10 s | each call to the portal but the question and `Release`. The first one may have to start the portal |
| Part 2: `START` | 2 s | GNOME's part of the portal, if it was only just started |
| Part 2: `RELEASE` | 1 s | then the socket is dropped. A busy computer gets the time: too early costs the permission. Also how long input may come before the portal says "activated" |

A 60 Hz screen draws every 17 ms, but a screen at 30 Hz or a busy computer can take longer than `ENTER`. Then a bare push
is answered with "held", the pointer gets in later, and the next touch crosses, about 0.04 s later.

## Budgets

| | Today | Part 1 | With part 2 |
|---|---|---|---|
| `deskweaved`, limit 5,767,168 | 5,611,560 | 5,625,872 | 5,371,728, see "The way" |
| At rest: threads, wake-ups in 10 s | 1, 0 | 1, 0 | 1, 0 |
| At rest: memory of its own | 844 to 908 KB | the same | 860 to 936 KB. The library, tried beside it: 948 KB |
| The bare pointer crosses | 0.19 s | 0.19 s | 0.19 s |

At rest there is no strip and no connection to the X server. Switched off: no session, no socket either.

## Tests

| What | Where |
|---|---|
| Part 1, pure: the strips of two unequal screens at each edge, and that the old place of the pointer is near none of them; the versions; the strip answers until the button is let go; it goes after the last push and with the capture; a strip that never works does not close the edge for ever, and one release brings it back, once; it answers only for its own edge, and goes with XWayland | `cargo test`, every pull request |
| Part 1, on a private X server (Xvfb): at each edge the pointer gets in without a button, not with one, and does when it is let go. "Not" is known after two round trips to the server, not after a time. An unknown and an untried desktop get no strip. Whoever gives up takes it away. After GNOME refuses `XdndSelection` there is a strip. What an X11 program holds at the edge does not move. An X11 window at the old place of the pointer changes nothing | every pull request that touches the daemon |
| **A real GNOME Shell**, `scripts/gnome-desktop-test.sh`: the bare pointer crosses; a window, marked text, a scroll bar and dragged text stay at home and are let go | a CI job, if `kvm` or the script changes: GNOME 46, about 2 minutes, of them 30 s for the test itself. With today's code it fails, as it should |
| Part 2, a **pretended portal**: the test plays the bus, GNOME Shell and the portal, with a pair of sockets as the input. Late, hung, dead, refused, closed; `Deactivated` and new screens before and after `Release`; `next()` polled once and dropped at every step: the same calls in the same order, none twice; which barrier is which edge; the place in `Release`; "activated" and events in both orders; a release that is read with the giving back; a stranger on the bus. each input event, and each of the four edges, as they were sent; GNOME's part that stands still or has only just started. 60 planted faults, all noticed | `cargo test`, every pull request |
| All kinds of drags, scales, two screens, top bar, dock, GNOME 46 to 51, 10 rounds each | by hand, on the branch `try/own-capture` of the fork, about 15 minutes for each version side by side. For every part of this plan |
| A real mouse, a touchpad, a locked and a suspended computer | by hand, from the window |

## The parts

Each is a pull request of its own, and useful alone. Lines without tests.

1. **A held window stays at home (about 270).** `wayland_held.rs` (+190), `wayland_capture.rs` (+80). The library stays.
   Also the short test on a real GNOME, and the quicker `Repair`.
2. **Our own portal capture on GNOME 46 and 48 to 50 (810).** `edge_portal.rs`, the rest in `wayland_capture.rs`. The library is asked everywhere
   else. Brings the place in `Release`, the edges of unequal screens, new edges without a new session, a lost capture that is noticed, and a
   portal that dies or hangs. GNOME 51 from 51.2 on came with part 3. GNOME 47
   keeps the library: GNOME Shell stood still there each time a second session began, and with the library it did not. Part 2 of 07c can start after this.
3. **It asks once, from GNOME 51.2 on.** `CreateSession2`, the token file, coming back after a lock, and what the app says when somebody stopped it.

**Postponed, and built with [04g](04g-own-capture-everywhere.md):** our own part for KDE, and our own layer shell for sway.

## Not proven yet

- GNOME 51: why drags hang there, on 51.2 too, with our own capture as with the library. Without a capture none hangs.
- Marking in an X11 program hangs now and then on GNOME 46 and 48, until the next click: 4 of 220 with today's code, 8 of 300 with part 1, 3 of 420 with part 2 (GNOME 46).
  The strip has no part in it, as the first question finds that button. Not looked into.
- KDE: nothing was tried here; 04g did. KWin can run without a screen, but the question of its portal is a window of KDE, and its input goes over an
  interface of its own, so the tries need a harness of their own: not little work.
- A screen at 30 Hz, or a busy computer: the pointer may get into the strip later than `ENTER`. Then the first touch is lost, and the next one crosses.
- Real hardware: a mouse, a touchpad, more than 60 Hz, a locked and a suspended computer.
- The session that is ended at the part of GNOME is not in the specification for programs. In a Flatpak it would be refused. Weave is no Flatpak.

## Left out, and why

- `input-emulation`, for being driven, and the last part of the library: [04f](04f-own-driven.md) and 04g.
- A held button without XWayland, on KDE and on GNOME 51: no way was found or tried. `Repair` stays for GNOME.
- Touchpad gestures: the portal does not tell them.
- Fractions of the 200 pixels for small screens: a screen is never that small.

## Sources

- [InputCapture portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.InputCapture.html), versions 1 and 2;
  [libei](https://libinput.pages.freedesktop.org/libei/); [`ashpd`](https://docs.rs/ashpd) 0.13; [`reis`](https://docs.rs/reis) 0.7
- [Layer shell](https://wayland.app/protocols/wlr-layer-shell-unstable-v1), [pointer constraints](https://wayland.app/protocols/pointer-constraints-unstable-v1),
  [relative pointer](https://wayland.app/protocols/relative-pointer-unstable-v1), [the X11 protocol](https://www.x.org/releases/current/doc/xproto/x11protocol.html)
- Read only for the behaviour: Mutter 46 to 51, KWin 6.7, sway 1.11
- The tries: branch `try/own-capture` of a fork, runs 51385893851 (questions, race), 51390528507 and 51391695429
  (the strip on 46, 50 and 51), 51392926706 (what goes wrong), 51400217157 and 51402929517 (the whole program), 51408286012 and 51409833044 (part 1 as it
  is, scales, unequal screens, unusual places, GNOME 47 to 49), 51412137802 (hot corner), 51416519346 and 51418994728 (letting go and going away, a daemon that stands still), 51420810471
  and 51422114311 (part 1 with the quicker `Repair`: 46 whole, 50 until its time was over, 100 rounds; the short test 10 times each), 51396885943 (at rest),
  51434876955 and 51437662898 (after the review: a hidden cursor before and after the repair; 46 and 50 whole, and the check `gnome`),
  51464939811, 51466623053, 51468690260 and 51472691938 (part 2 after the review: its questions, the part of GNOME that hangs, the emergency keys, each edge, 47, and the drags),
  and 51825598456, 51826446758 and 51827884997 (GNOME 51.2: the drags, somebody who comes in through another edge, and the drags without Weave)
- 04b ("A button held at home"), 07c ("GNOME"), issue #59
