# 04g: Our own capture everywhere, and Lan Mouse goes

> **Built**, all four steps. "Today" means the time before.

## Goal

- Each Wayland desktop gives its edges to our own code: `input-capture` and `input-event` go, and with them the last code of Lan Mouse (issue #59).
- No desktop gets worse than today in a way that people meet often.
- The service gets about 500 KB smaller (503 KB were measured for step 2), and 13 packages less are built.

No source of Lan Mouse or of another GPL program is opened.

**Before it:** plan 04f, all three steps, and 04e part 3 (GNOME 51.2 and the saved permission, `task/04e3-capture-token`). The height at the edge on GNOME (`fix/height-at-the-edge`) comes first, too.

## What people see

| When you control another computer from this one | Today | After |
|---|---|---|
| KDE: your pointer arrives on the other computer | always in the middle of the edge | at the height where it left, and home at the height where it came back (step 1) |
| sway and the like: the same | in the middle | at that height (step 3). Home: where it left |
| sway 1.9 (Ubuntu 24.04) | **does not work:** every second way home fails, and what you type goes to this computer, too | works (step 3); the pointer comes home where the mouse has left it. With two screens it comes home early, see "Limits" |
| KDE: Weave starts | asks each time | once, if KDE keeps the permission; to be tried (step 1) |
| KDE: another computer comes in through a new edge | asks, and the mouse part of Weave stands still, very likely until the answer | does not ask, and is ready in 1.5 s (tried) |
| KDE: the part for permissions **ends** while your pointer is away | home, but Weave still says that you control the other computer, and nothing goes over the edge any more | home, and it works again by itself (tried) |
| KDE: you press KDE's own keys to get the pointer back (Meta+Shift+Escape) | the same: stuck | home, and it works again (tried) |
| KDE: that part **hangs** while your pointer is away | nobody can promise anything, and Weave says nothing | Weave's pop-up says so, and names the keys that help. They do (tried) |
| GNOME 51.0: another computer comes in through a new edge | asks, and the edge is dead after it | works (step 2) |
| GNOME 51.0: a file or text dragged to the edge | hangs now and then, until Escape or the next click | the same: with the same files and texts side by side it hung in 16 of 120 drags with the library and in 18 with ours, on 51.2 in 24 and in 16 (step 2) |
| GNOME 45 and 47 (their distributions have ended) | works | **not possible**, and the app says so (step 2) |
| KDE, sway: another computer controls this one, and a hand here pushes at the edge | the first key that it sends can get lost | it does not |

## Who has which version

From repology.org, 26 December.

| | Versions in distributions |
|---|---|
| GNOME | 46 (Ubuntu 24.04), 48 (Debian 13), 49 (CentOS Stream 10, Fedora 43), 50 (Ubuntu 26.04, Fedora 44), **51.0 (Ubuntu 26.10, Debian 14)**, 51.2 (Fedora 45, Arch, Tumbleweed) |
| GNOME 45, 47 | openSUSE Leap 15.6, Ubuntu 24.10, Fedora 41: all ended |
| KDE | 5.27 (Kubuntu 24.04, Debian 12), 6.3 (Debian 13), 6.4 (Leap 16.0), 6.6 (Ubuntu 26.04, Leap 16.1), 6.7 (Ubuntu 26.10, Debian 14 with 6.7.4, Fedora 43), 6.8 (Fedora 44 and 45, Arch, Tumbleweed) |
| sway | 1.9 to 1.12 |

## Which way on which desktop

| Desktop | Way | Asks |
|---|---|---|
| GNOME 46, 48 to 50 | `edge_portal.rs`, as today | as today |
| GNOME 51 and later | the same, without the strip of 04e | once |
| **KDE 6** | **the same code**, other names | see step 1 |
| KDE 5.27, if its portal does not know InputCapture at all | strips, see below | **never** |
| sway, Hyprland, niri, COSMIC, Wayfire, river, labwc, Mir and others with a layer shell | **`edge_strips.rs`, new** | never, as today |
| GNOME 45 and 47, Cage, Weston, others with neither | "Not possible on this desktop" | |

**The choice is made once, before anything is asked, and it is written down in one place:** GNOME and KDE: the portal. All others: strips. A user who said no, a portal that does not answer, or one that
ends, **never leads to strips**: the app says why there is no capture, as today.

The one exception is a KDE whose portal has no InputCapture. 5.27 is one (tried), and nobody was asked there. **The call is `CreateSession`, and only two answers count: `org.freedesktop.DBus.Error.UnknownMethod` and
`org.freedesktop.DBus.Error.UnknownInterface`.** Every other error does not, also `ServiceUnknown` and `NoReply`: then the portal is gone. The question for the version (`portal_version`), which 04e part 3 has for the
token of GNOME 51, decides nothing here: an error there counts as version 1. **Until step 3** such a KDE stays with the library, which takes its layer shell; after a refusal or silence the library is not asked.

`wayland_capture.rs` stays above both, with its rules for a push, for held buttons and for a drag. `Inner::Library` becomes `Inner::Strips`.
Hyprland has a portal of its own since 1.4.0, but its layer shell works on older ones, too, and asks nothing: one way is enough.

### KDE: the portal

The bare pointer works there with our code on Plasma 6.3, 6.6, 6.7 and 6.8. **Not tried yet:** a drag, a second screen, scaling, a panel at the edge. What is GNOME's in it becomes a value:

- The name of the desktop's part: `org.freedesktop.impl.portal.desktop.kde`. We wait for it at the start and end the session there if the portal is dead: KDE before 6.6.7 and 6.7.0 to 6.7.4
  (**Debian 14**) does not notice that itself, and all input would stay away ([523515](https://bugs.kde.org/show_bug.cgi?id=523515)).
- The lock screen: `org.freedesktop.ScreenSaver` says when KDE locks and unlocks, by hand and by itself. We listen to it: the input goes home at a lock, and goes over again after the unlock (tried in step 1, 6.3 to 6.8).
- The place in `Activated` lies outside the screens as a rule (1285 of 1280). `position` in `crossing.rs` keeps it between 0 and 1.
- **KDE 6.3 does not say which edge it was:** no `barrier_id` in `Activated`. Then the edge that lies nearest to the place counts, three lines.
- Edges can be set again on the same session, and nobody is asked again.
- The version is not asked. An unknown KDE counts as the newest one.
- The permission: the portal has version 2 on Plasma 6.8 in Fedora 45, so the token of 04e part 3 is sent. If KDE gives none back, it asks at each start, as today.
- **Drags over the edge are not in this plan.** `Drag::is_possible` stays off on KDE. 07c takes them up afterwards.

### sway and the like: strips

Six public protocols (the sixth is `wp_viewporter`, for sway 1.9); `wayland-client` and `wayland-protocols*` are in the tree. No new package, no thread; one more connection to the desktop while an edge is watched.

1. A see-through layer surface along each stretch where the desktop ends (`outer_edges` in `crossing.rs`, places from xdg-output): 1 pixel thick, layer `overlay`, exclusive zone -1, **no keyboard**
   unless `crossModifier` is set (see below).
2. The pointer enters it: `Told::Begin`, with the height. **It is not locked yet.** At the end of the screen it stops by itself, and relative motion goes on telling how far the hand pushes. Does it leave the strip: over.
3. It crosses. In this order: ask for the lock (`zwp_locked_pointer_v1`), for the keyboard (`exclusive`), for the desktop's own shortcuts (`zwp_keyboard_shortcuts_inhibitor_v1`), then wait for the keyboard
   (`wl_keyboard.enter`). If the lock is not there by then, it is taken away and asked for once more. **If there is still none 30 ms after this last question, the strip grows over the whole screen** (sway 1.9): the
   pointer then moves on it, unseen, and no program here gets anything. A lock that comes after that is kept, and the strip stays grown until the way home. If the keyboard is not there within 1 s, or the pointer has left
   the strip: `Told::Lost`, home. No `sync` before the crossing.
4. Giving back: lock and shortcuts go, the strip is small again if it grew, keyboard `none`, then a `sync`. Its answer is `Told::Home`. The pointer may still lie in the strip, and nothing "enters" then, so an outward motion there counts as a new touch.
   To be tried: `set_cursor_position_hint` before the lock goes. If sway and labwc follow it, the pointer comes home at the right height there, too.
5. `unlocked`, the keyboard leaves, the strip is `closed`, the inhibitor says `inactive`, or **the pointer leaves our surface while there is no lock**: the desktop took the input back, `Told::Lost`.
6. Screens change: new strips. Nobody is asked, so no `Told::Anew`.

The surface, the seat and the reading of the socket come from `virtual_input.rs`: `flush`, `step`, `sync` and `Output` move to a small module that both use. `Late` and `Reader` are not used here, as a capture writes only a
few requests. If the desktop does not answer a giving back within 1 s (`RELEASE`, as at the portal), the connection is dropped, which gives everything back.

**If Weave itself hangs** while the pointer is away, the portal has the desktop's own keys, but strips have no way out except another console. Cheap, and to be tried in step 3: `alarm` of the system (`libc` is in the tree).
While the pointer is away over strips, Weave sets it to 30 s again and again; if Weave stands still, the system ends it, and the desktop takes the strips away with it. If that does more harm than good (a file on its way
stops, too), it stays out, and the limit is named in the docs.

**A held button** stays at home by itself on sway and labwc: while a button is held, a strip is not entered. The protocol does not promise it, so it is tried on each desktop.

**Refused for KDE 6:** strips there, too. KWin has the protocols, and nobody would be asked. But KDE asks on purpose, and the portal is proven. It stays the way out if step 1 stops.

**`crossModifier`** ("cross only while Control is held"): Wayland tells the state of Control only to who has the keyboard. So **only if it is set**, the strip takes the keyboard at the touch already.
What is typed while the pointer lies at the edge then goes nowhere; the docs say it. At the crossing there is no keyboard to wait for: the lock is asked for once, the 30 ms count from there, and without a lock the strip
grows. **Untried;** labwc gave no lock in this order, so there the strip will grow. It is tried on labwc first.

**Keys that are held at the crossing** stand in the list of `wl_keyboard.enter`. They are not sent, as they were pressed for a program here, and their release is dropped. Control, Alt, Shift and Super count for
`crossModifier`, but are not sent either: to use one over there, press it there. That is what our portal code does.

### Our own events

`Told::Input` carries `Motion`, `Modifiers` or an `EventKind` from `lane.rs`, in place of `input_event::Event`. Two translations become one.

## The steps

Each is a pull request of its own, useful alone. Lines without tests, estimated.

| | What | Lines | `deskweaved`, today 5,293,512 |
|---|---|---|---|
| 1 | **KDE through our own portal code**, with the height | about +70 | to be measured |
| 2 | **GNOME 51.0 and unknown versions, too. The portal part of the library goes**, with `ashpd` | about +30, -20 | **-503 KB** (measured) |
| 3 | **Strips. `input-capture`, `input-event` and `allow-git` go** | about +500, -250 | may add up to about 80 KB, to be measured. 12 packages less |

**Step 1** also brings a test on a real KDE into CI, beside `gnome`: Fedora 45 in a container, when `kvm` changes, about 3 minutes, about 200 lines.

**Step 2** takes something away: see "Decided". With it goes the abort at the end after the portal was started anew.
Also: when the part of the portal that is GNOME's or KDE's own has restarted, being controlled comes back at the next crossing, as it does after the portal itself. Today Weave takes that for a stop by hand. The bus says
that the name has gone (`NameOwnerChanged`), before the session is closed.

**Step 3** also: `tests/deps.rs` forbids both names; `deny.toml` loses lan-mouse in `allow-git`; the log filters, `docs/architecture.md` and `docs/features.md` are put right.

**After step 3 nothing of Lan Mouse is in Weave.** The licence stays GPL-3.0-only all the same: 32 source files carry "Derived from TwinDesk", and the app uses Slint under the GPL.

## What must be tried, and where

What was tried before the first line stands in "Found before the start".

"Library" and "ours" are always tried side by side. The bare pointer 100 rounds, all else 20.

| Step | Where | What |
|---|---|---|
| 1 | Fork: KDE 6.8 (Fedora 45), **6.7.4 (Debian 14)**, 6.6 (Ubuntu 26.04), **6.3.6 (Debian 13)** | away and back, all four edges; a panel that hides itself at the edge; KWin's own actions at edges and corners; scaling 1.25 and 1.5; two screens of different height; new edge and new screen on the same session, and whether it asks; the token; wheel, Shift, Super |
| 1 | the same without 6.3.6 | seven kinds of drag as in 04e, early and late: what crosses with the button held, what hangs. |
| 1 | the same, "killed" above all on 6.7.4 | portal, KDE's part and Weave killed and stopped while the pointer is away; the lock screen, by hand and by itself after a while; Meta+Shift+Escape |
| 2 | Fork: GNOME 51.0 (Ubuntu 26.10) and 51.2 | the drags of 04e; a new edge; the portal started anew, and Weave ends with code 0 |
| 3 | Container here: sway 1.9, **also with two screens** (the pointer comes home early, and nothing stays away). Fork: sway 1.10 to 1.12, labwc 0.7 and 0.20 | all of the first two rows; scaling 1.5; sway stopped 3 s and killed; a lock screen; a full screen program; a notification under the pointer; a click on the last pixel right after coming home; crossings with `crossModifier` and with a key held |
| 3 | the same, above all sway 1.9 while the strip is grown | **Weave killed and stopped while the pointer is away**, with and without `alarm`, and the way out by another console |
| 3 | Fork: KDE 5.27 (Ubuntu 24.04), whose portal has no InputCapture | strips, away and back |
| 3 | Fork, half a day for all of them: Hyprland, niri, COSMIC | away and back, a key, a held button. Hyprland with two screens, as it was reported to lose a lock there ([4464](https://github.com/hyprwm/Hyprland/issues/4464)). What does not start without a screen stays "not tried" |

In every pull request afterwards: step 1 with the pretended portal of 04e, which gets a KDE without a saved permission, one whose edges cannot be set again, and one without `barrier_id`; step 3 with a client in `tests/kvm/sway.rs` that watches what home gets.
Tests of their own: `crossModifier` set and not set, a key held at the crossing, its release after it.
Planted mistakes, at least: no `Enable` after new edges; GNOME's name on KDE; **the wrong edge at a corner** when none is named; **strips after a refusal, after a silent portal, and after one that is gone**; the lock asked for
at the touch, and only after the keyboard came; no second request for the lock; keyboard taken at the touch without `crossModifier`; a held key sent over; no `Home` without the `sync`; the strip at the inner edge of two screens;
`unlocked` not noticed; the pointer that leaves a grown strip not noticed.

## What can go wrong

| What | Then |
|---|---|
| The desktop never locks the pointer (strips) | the strip grows over the screen. If the keyboard does not come either, each crossing ends after 1 s at home, and the app says each time that another program has the keyboard (built so: it can be true each time) |
| The desktop hangs while the pointer is away | nothing moves here, as with every program. Giving back has 1 s, then the connection goes |
| Weave hangs while the pointer is away | portal: the desktop's own keys. Strips: `alarm` if it holds, else only another console. With a lock that is as today; **on sway 1.9 it is new for the mouse**, which today is not held there at all |
| Another program has an `exclusive` layer, too (a start menu, a lock screen) | the desktop chooses one. If the keyboard leaves us: `Lost`, home |
| No inhibitor (labwc, river, Mir) | the desktop's own shortcuts work here, also while the pointer is away: Alt+Tab changes the program on this computer |
| A panel lies at the edge | the last pixel of an edge that leads somewhere is ours, as today. The panel can still be clicked beside it |

## Not decided: the keys at a computer that is controlled

Ctrl+Alt+Super+Esc ends the control only on the computer that controls. On a controlled computer with Wayland Weave never gets what is typed there: 0 of 36 on GNOME 46, 51.0
and 51.2, before and after step 2. X11, Windows and a Mac see it. The way for that would be the portal `GlobalShortcuts`: Weave names a shortcut, and the desktop says when it was pressed.

| Desktop | Offered | The person gets |
|---|---|---|
| GNOME 51 (from 48 on, to be tried) | yes, by its portal | very likely one question of GNOME that shows the keys: Add or Cancel |
| KDE 6.7, 6.8 | yes | to be tried: a question or nothing, and the keys can be changed in its settings |
| Hyprland | yes | the person writes a line into its settings |
| GNOME 46 (Ubuntu 24.04), sway, labwc | no | |

- **When it asks:** right after the question about being controlled, never by itself later. A no there must not take the control away.
- **How much:** about 120 lines beside `remote_desktop.rs`, with its calls (a session, `BindShortcuts`, the signal `Activated`), and 80 of tests. About 10 KB of program, and nothing new linked.
- **First to try, one day:** whether the keys arrive while the other computer holds a key or never stops moving, and whether GNOME takes Weave without a program file of that name.
- **Stays impossible:** GNOME 46 and sway, and a desktop that hangs.
- **Without any code:** each of these desktops can run a command for a shortcut, and `deskweave pause on` ends the control.

## Limits that stay

- Touchpad gestures do not cross. Neither way tells them.
- One seat: with two mice and two pointers on one computer, only the first can cross.
- **sway 1.9 with two screens: comes home early.** The strip grows over one screen only, and a pointer that wanders to the other one is home. A surface for each screen would be more code for one old version. A notification that comes under the pointer does the same, on one screen, too.
- **KDE: a held button does not stay at home.** With the library and with our code 10 of 10 crossed. KDE does not say that a button is held, so nobody is asked there. Since 0.2.3 the pointer comes back when
  the button is let go, and what was dragged is let go at the edge here.
- GNOME 51 loses a drag at the edge now and then, with every way that was tried. Without a capture none hangs.
- What is held in a program of Wayland is known only on GNOME 46 to 50 (the strip of 04e), and on sway and labwc.
- GNOME, two screens: somebody who comes in from another computer can arrive at the wrong height if the pointer here lies right at the outer edge of the other screen.
- No test of its own, for later: the way of sway must never say that the portal has ended (`has_portal_ended`). That needs a pretended compositor.

## Stop here

- **Step 1:** two working days for the tries that are left. If, on 6.8 or 6.7, fewer than 100 of 100 crossings and ways back of the bare pointer work, or the input does not come home after a killed portal or for a lock screen, or more than
  10 drags in 140 hang above what hangs with the library, and the cause is not found in that time: KDE keeps the library, step 2 does not come, and we ask again whether strips are the way for KDE.
- **Step 2:** 9 and 19 of 140 hung in two tries, so one try of 140 says little. It is tried with 280 rounds on 51.0. More than 55 that hang: it waits for Ubuntu 26.10 to get 51.2. (It was 21. The "4 of 140" in plan 04e left out the files of X11 programs, so it cannot be compared.)
- **Step 3:** three working days until 100 of 100 of the bare pointer, and 20 of 20 of all else, on sway 1.12 and labwc. If not, the library's layer shell stays; the 503 KB of step 2 are won by then. **If only sway 1.9 misses it, step 3 goes on**, as nothing works there today.
  If strips fail only on KDE 5.27, it becomes "not possible on this desktop", and the docs say so.
- None of the steps changes the queue, the rules of a push or `Repair`. If one needs to, it is too big: back to this plan.

## Found before the start

Tried on 26 December in containers on machines of the fork, with the pretended hand of each desktop, 20 rounds each. "Our code" is `edge_portal.rs` with KDE's name in it, and three lines for 6.3.

**KDE**

| | 6.3.6 (Debian 13) | 6.6.7 (Ubuntu 26.04) | 6.7.4 (Debian 14) | 6.7.5 (Ubuntu 26.10) | 6.8.4 (Fedora 45) |
|---|---|---|---|---|---|
| over and home, library and our code | 20 of 20 | 20 of 20 | 20 of 20 | 20 of 20 | 20 of 20 |
| at the right height, over and home, our code (the library: always the middle) | all | all | all | all | all |
| each of the four edges set anew on the same session, 5 times there and back: nobody is asked | all | all | all | all | all |
| KDE's own part is killed: home, and it works again by itself | 0.05 s, yes | 0.05 s, yes | 0.05 s, yes | 0.05 s, yes | 0.05 s, yes |
| the portal is killed: home, and the app says why | not tried | 0.05 s | 0.05 s | 0.05 s | 0.05 s |
| the screen is locked by hand: home, nothing goes over, and it works again afterwards | yes | yes | yes | yes | yes |
| Meta+Shift+Escape: home, and it works again | yes | yes | yes | yes | yes |

- **With the library,** when KDE's part is killed or Meta+Shift+Escape is pressed, the input is home as quickly, but Weave says for ever that it controls the other computer, and nothing goes over any more (6.7.4 and 6.8.4).
- After the *portal itself* was killed, `control` has to be turned on again, as with the library. On 6.7.4 the library does not even bring the pointer home.
- One of the two is **stopped** and hangs (6.7.4 and 6.8.4). The portal: ours brings the pointer home after 2.7 s. KDE's own part: the pointer stays away, but the app names the keys, and Meta+Shift+Escape brings it home. The library brings it home in neither case and says nothing.
- KDE 5.27.11 (Ubuntu 24.04): `CreateSession` is answered with `UnknownMethod`. The library takes strips: 20 of 20 over and home, nobody is asked.

**Strips:** a program of 120 lines, 20 crossings for each order, 10 steps of the mouse, a key and a click after each. "Yes" is 20 of 20 with nothing at home, "no" is 0 of 20.

| | sway 1.9 | sway 1.10.1 | sway 1.12 | labwc 0.7.1, 0.8.3, 0.20.2 |
|---|---|---|---|---|
| lock at the touch, keyboard at the crossing | no | no | no | yes |
| lock, then keyboard | no | no | no | **yes, 0.15 ms** |
| keyboard, then lock | no | yes | yes | no |
| **lock, then keyboard, and the lock once more when the keyboard is there** | no | **yes** | **yes** | **yes**, never needs the second one |
| **the strip grows, no lock** | **yes, 0.3 ms** | yes | not tried | yes, but the first step of the mouse is still seen at home |

- sway 1.9 gives a layer surface no lock at all, also not when asked 30 times. **Today's library fails there, too:** 10 of 10 go over, 5 come home, and in the other rounds the program here gets the keys.
  On sway 1.10 and 1.12 the library does 10 of 10 both ways. The grown strip is about 15 lines: one see-through pixel, stretched (`wp_viewporter`), and not a picture as big as the screen.
- The height is told at the touch, relative motion goes on at the edge (15 of 15 steps), and keys go home until the crossing.
- Coming home after `sync`: the program here has keyboard and pointer again in 20 of 20, everywhere.
- A held button: the strip is not entered. After it is let go, sway enters it at once, labwc with the next step of the mouse.

Found in step 1:

- KDE 6.8.4 has version 2 of the portal and saves the permission, but only if the user ticks a box that starts without a tick. The token stays the same from start to start. It holds over a killed part of KDE, too.
- 6.7.4 needs the end of the session said to KDE's own part when the portal is dead, as GNOME 46 does.
- A held button crosses each time, and what is dragged hangs (20 of 20, with the library as well). Repaired in 0.2.3, see "Limits that stay".

Found in step 2, on GNOME 51.0 (Ubuntu 26.10) and 51.2 (Fedora 45), with the real portal and a pretended hand:

- 21 of 280 drags hung on 51.0 (10 and 11 of 140), 18 of 140 on 51.2: all of them files and texts. No window, marking or scroll bar hung.
- The library is no better: 120 drags each of the same files and texts, 16 against our 18 on 51.0, 24 against our 16 on 51.2. What hangs sticks to the pointer. Escape ended it 46 of 46 times, and a click drops it.
- 51.0 saves the permission, too: Weave started again, and nobody was asked.
- Another computer comes in through each of the other edges: nobody is asked, and a bare push crosses afterwards (5 of 5). With the library it was 0 of 5.
- When the part of the portal that is the desktop's own is killed, being controlled comes back at the next crossing (tried on KDE 6.8.4). On GNOME only the pretended desktop of the tests has tried it.
- When the portal of GNOME is killed, capturing works again after it was turned off and on, nobody is asked, and Weave ends with code 0.
- The input can end a moment before the bus tells why. Then Weave took it for a stop by hand, and being controlled stayed off. Now it asks the bus.
- **Open:** on GNOME up to 50 a no leaves no mark, so another question can follow it when a guest comes in after the portal has restarted. A refusal can also mean a locked
  screen there, so it needs the question about the lock first. On KDE with version 1 of the portal it is repaired: a no is marked until the next yes.
- A capture is opened at most once in a second. If an opening fails for another reason than the lock, it stays off as before, until control is allowed again,
  or until another computer controls this one again after that had ended, too.
- The service has 4,820,608 bytes, 506,920 less than after step 1. One package less is built.

**Step 3, built** (26 December; headless, with a virtual mouse and keyboard, no real hand):

| | sway 1.9 | sway 1.10.1 | sway 1.12 | labwc 0.7.1, 0.8.3, 0.20.2 |
|---|---|---|---|---|
| the bare pointer, away and home | 100 of 100 | 100 of 100 | 100 of 100 | 100 of 100 each |
| with `crossModifier` | 100 of 100 | 100 of 100 | 100 of 100 | 100 of 100 each |
| the strip grows | always | never | never | never |

- **With `crossModifier`** the keyboard, taken at the touch, goes back for a moment at the crossing, and then the order is as always. So labwc gives the lock there, too, and nothing grows.
- labwc may give the lock and the keyboard together. So the second question for the lock waits for a `sync`, else it takes away a lock that is there already.
- **`set_cursor_position_hint` stays out:** sway does not follow it for a strip, and labwc 0.8.3 put the pointer at the other end of the screen. The pointer comes home where it left.
- **An open menu that has the keyboard for itself:** sway from 1.10 on does not give it to us, and the app says so (`no_keyboard`). sway 1.9 and labwc do, and the menu has it again afterwards.
- **`alarm` stays in.** It costs one call of the system for each piece of input while the pointer is away, and nothing at home. It ends a Weave that hangs. One that was stopped (`SIGSTOP`) ends only when it goes on, so against that nothing helps but another console. Nothing starts an ended Weave again but the person or the next login, and it writes no line.
- **When the pointer is home, a strip that still has the keyboard goes,** and a new one comes. KWin 5.27 leaves it there for good, niri for a moment, and nothing here would get a key.
- **The strip where another computer came in** goes with it, else its last pixel would take the clicks for good.
- **sway 1.7** (Ubuntu 22.04, Debian 12) crosses and comes home as well. It tells a wheel only in whole clicks, and keeps a screen that was turned off in its own reckoning of places.
- **A lock on labwc** takes the pointer and the keyboard only with the first picture of the lock screen, 3 to 7 ms later. 0.7.1 and 0.8.3 hide the strip first (`wl_surface.leave`), and that counts. 0.20.2 says nothing.
- **niri 26.04** (as a window of a headless sway): the bare pointer and a lock screen 5 of 5, what the other computer types 10 of 10, a held button once. It moves the keyboard up to 20 ms after it has answered; see the strip that goes, above.
  `crossModifier` was tried there only with a pretended Control, 10 of 10, as niri does not tell which keys of a virtual keyboard are held. **Hyprland and COSMIC: not tried,** they do not start without a graphics card.
- **The pointer is seen** at the touch, and at once when it is home (`wp_cursor_shape`; compared on pictures of all six). While it is away it is not.
- Two screens on labwc: 20 of 20 on all three.
- A lock screen of labwc 0.7.1 never gets the pointer, also without Weave.
- A panel (layer `top`) does not cover the strip. A notification (layer `overlay`) does on sway from 1.10 on and on labwc.
- At rest on sway 1.9: one thread, no wake-up in 20 s, 624 kB of memory of its own (636 kB with the library). The program is 89 KB bigger until the library goes.

**The end, built** (26 December): the library is gone, and with it 14 packages: `cargo build` of the service compiles 105 now, 119 on the main branch before.

- **KDE 5.27.11 (Ubuntu 24.04) goes through strips:** the bare pointer 100 of 100, with `crossModifier` 100 of 100, each time at the right height, with the keyboard there and then here again.
  Alt+Tab and the Meta key go to the other computer. Nobody is asked. The strip never grows.
- **KWin 5.27 leaves the keyboard to a strip that does not want it any more.** The pointer came home, but no program here got a key (0 of 100). So the strip goes, and a new one comes.
  The same on each desktop that has not moved the keyboard by its answer to `sync`, such as niri (30 of 30 afterwards).
- **The lock of KDE 5.27 needs no listener:** KWin itself takes pointer and keyboard from the strip at a lock, and gives a strip nothing until the unlock (5 of 5, and with the pointer at home). A held button does not cross.
- **When KWin 5.27 crashes and starts anew,** Weave goes on, but its edges stay closed until control is allowed again or Weave starts again. It was so before.
- With a portal that knows nothing of InputCapture KDE gets strips; with one that is silent or gone, or after a no, nothing.
- The service: 4,881,560 bytes before step 3 (0.2.3), 4,991,064 after it, 4,851,104 after step 4. With all tasks of one kind (27 December) it is 4,734,584 without both steps and 4,695,504 with them. Memory of its own with a neighbour, the pointer at home: about 620, 620 and 608 KiB.
  One thread and no CPU time in 30 s at rest in all three.
- **A click at an edge** on KDE 5.27: KDE offers no virtual mouse, so the first click only opens the strips for half a second, and the next one gets through (2 of 2).
- **KWin 5.27 gives the keyboard to a strip that did not ask:** at a click on it (4 of 4), and after the unlock, if the pointer was away at the lock (6 of 6). Nothing typed reached a program
  until the next click into one. So such a strip goes at once, and a new one comes, open as long as the others are. With a needed key the second click gets through now, not the third.
  And the pointer does not cross any more while a button is held that was pressed at the edge.
- **The keyboard comes home up to 1 ms after the pointer** on KDE 5.27. A key pressed within that time is lost, the next one arrives (of 240 keys sent at once 231 were lost, of 480 sent later none; and one in 5,520 crossings of a long trial).
  A build from nothing takes as long as before: 80 s before 04g, 82 s after the three steps, 78 s now, on three computers of the same kind.
- **No way over the edge** ("Not possible on this desktop"): GNOME 45 and 47, and what has neither a portal nor a layer shell. By the table of wayland.app that is Weston, Cage and GameScope.
  Tried on Weston and Cage: the log says which part is missing.

## Decided

26 December:

1. **GNOME 51.0 and unknown newer versions get our own code** when the library goes. The loss, more drags that hang, is named in the docs; the gain: the library's edge was dead after another
   computer had come in through a new one (3 of 3). **GNOME 45 and 47 become "not possible"**, with a plain sentence. 04e part 3 opens ours from 51.2 on; step 2 only takes that lower limit away.
2. **Step 2 is not merged before KDE 6.6 or 6.7 has been tried,** as there is no way back to the library after it. Both have been.
3. **KDE goes through the portal.**

## Sources

- [InputCapture portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.InputCapture.html); [libei](https://libinput.pages.freedesktop.org/libei/)
- [layer shell](https://wayland.app/protocols/wlr-layer-shell-unstable-v1), [pointer constraints](https://wayland.app/protocols/pointer-constraints-unstable-v1), [relative pointer](https://wayland.app/protocols/relative-pointer-unstable-v1),
  [shortcuts inhibitor](https://wayland.app/protocols/keyboard-shortcuts-inhibit-unstable-v1), [xdg-output](https://wayland.app/protocols/xdg-output-unstable-v1)
- KDE bug [523515](https://bugs.kde.org/show_bug.cgi?id=523515)
- How sway and labwc deal with a lock and the keyboard: told by the reviewer of this plan in own words. Whoever writes step 3 does not open their sources. KWin: [D13492](https://phabricator.kde.org/D13492)
- The tries: 04e ("GNOME 51", "Tried again on GNOME 51.2"), 04f (sizes; KDE run 51777385810)
