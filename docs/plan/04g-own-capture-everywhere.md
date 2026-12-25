# 04g: Our own capture everywhere, and Lan Mouse goes

## Goal

- Each Wayland desktop gives its edges to our own code: `input-capture` and `input-event` go, and with them the last code of Lan Mouse (issue #59).
- No desktop gets worse than today in a way that people meet often. Where one does, this plan says so, with numbers.
- The service gets at least 500 KB smaller (503 KB were measured for step 2), and 13 packages less are built.

Only public protocol texts, crates under MIT or Apache, and tries. No source of Lan Mouse or of another GPL program is opened.

**Before it:** plan 04f, all three steps, and 04e part 3 (GNOME 51.2 and the saved permission, `task/04e3-capture-token`). This plan uses both.
The height at the edge on GNOME is a pull request of its own and comes first (`fix/height-at-the-edge`); this plan brings it to the others.

## What people see

| When you control another computer from this one | Today | After |
|---|---|---|
| KDE: your pointer arrives on the other computer | always in the middle of the edge | at the height where it left, and home at the height where it came back (step 1) |
| sway and the like: the same | in the middle | at that height (step 3). Home: where it left |
| sway 1.9 (Ubuntu 24.04) | **does not work:** every second way home fails, and what you type goes to this computer, too | works (step 3); the pointer comes home where the mouse has left it |
| KDE: Weave starts | asks each time | once, if KDE keeps the permission; to be tried (step 1) |
| KDE: another computer comes in through a new edge | asks, and the mouse part of Weave stands still, very likely until the answer, as was found on GNOME 51 | does not ask, and is ready in 1.5 s (tried) |
| KDE: the part for permissions **ends** while your pointer is away | the pointer is home, but Weave still says that you control the other computer, and going over the edge does not work any more | the pointer is home, and it works again by itself (tried) |
| KDE: you press KDE's own keys to get the pointer back (Meta+Shift+Escape) | the same: stuck | home, and it works again (tried) |
| KDE: that part, or KDE itself, **hangs** while your pointer is away | nobody can promise anything, and Weave says nothing | Weave's pop-up says so, and names the keys that help. They do (tried) |
| GNOME 51.0: another computer comes in through a new edge | asks, and the edge is dead after it | works (step 2) |
| GNOME 51.0: a file or text dragged to the edge | hangs in 4 of 140 | **hangs in 9 and 19 of 140** (two tries), until the next click (step 2) |
| GNOME 45 and 47 | works | **not possible**, and the app says so (step 2). See below: hardly anybody has them |
| sway: the screen is locked while your pointer is away | noticed at the next touch of the edge | at once (step 3) |
| KDE, sway: another computer controls this one, and a hand here pushes at the edge | the first key that it sends can get lost | it does not (KDE step 1, sway step 3) |

Being controlled does not change anywhere.

## Who has which version

From repology.org, 26 December.

| | Versions in distributions that are still cared for |
|---|---|
| GNOME | 46 (Ubuntu 24.04), 48 (Debian 13), 49 (CentOS Stream 10, Fedora 43), 50 (Ubuntu 26.04, Fedora 44), **51.0 (Ubuntu 26.10, Debian 14)**, 51.2 (Fedora 45, Arch, Tumbleweed) |
| GNOME 45, 47 | openSUSE Leap 15.6; Ubuntu 24.10 and Fedora 41. All of them have ended |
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

**The choice is made once, before anything is asked, and it is written down in one place:** GNOME: the portal. KDE: the portal. All others: strips. A user who said no, a portal that does not answer, or one that
ends, **never leads to strips**: the app says why there is no capture, as today. The one exception is a KDE whose portal answers and says that it has no InputCapture. That is not a no of the user, as nobody was asked.
KDE 5.27 is one. It is a few lines: the portal's `version` is read anyway, and "no such interface" is another answer than silence. The docs say that KDE 5.27 asks nobody.
Strips do work there: the library uses them on 5.27 today. If it takes more than a few lines, KDE 5.27 becomes "not possible on this desktop".

`wayland_capture.rs` stays above both, with its rules for a push, for held buttons and for a drag. `Inner::Library` becomes `Inner::Strips`.
Hyprland has a portal of its own since 1.4.0 (July 2026). The layer shell works on older ones, too, and asks nothing, so it comes first there, and one way is enough.

### KDE: the portal

The bare pointer works there with our code on Plasma 6.3, 6.6, 6.7 and 6.8: see "Found before the start". **Not tried yet:** a drag, a second screen, scaling, a panel at the edge. What is GNOME's in it becomes a value:

- The name of the desktop's part: `org.freedesktop.impl.portal.desktop.kde`. We wait for it at the start and end the session there if the portal is dead.
  KDE itself does not notice a dead portal before Plasma 6.6.7 and in 6.7.0 to 6.7.4, and all input stays away ([523515](https://bugs.kde.org/show_bug.cgi?id=523515), repaired in 6.6.7 and 6.7.5).
  **Debian 14 has 6.7.4**, so there our own end of the session has to do it, and that is where it is tried.
- The lock screen. If the input stayed ours while KDE locks, nobody could type the password. KDE ends the capture itself when it locks. When it locks by itself after a while: to be tried with the pull request, but it is the same way in KDE.
- The place in `Activated` lies outside the screens as a rule (1285 of 1280). `position` in `crossing.rs` keeps it between 0 and 1. KDE takes a place in `Release`.
- **KDE 6.3 does not say which edge it was:** `Activated` has no `barrier_id` there. Then the edge that lies nearest to the place counts, three lines.
- Edges can be set again on the same session, and nobody is asked again.
- The version of the desktop is not asked. An unknown KDE counts as the newest one.
- The permission: the portal has version 2 on Plasma 6.8 in Fedora 45, so the token of 04e part 3 is sent. If KDE gives none back, it asks at each start, as today.
- **Drags over the edge are not in this plan.** `Drag::is_possible` stays off on KDE. 07c takes them up afterwards.

### sway and the like: strips

Five public protocols; `wayland-client` and `wayland-protocols*` are in the tree. No new package, no thread. One more connection to the desktop, only while an edge is watched.

1. A see-through layer surface along each stretch where the desktop ends (`outer_edges` in `crossing.rs`, places from xdg-output): 1 pixel thick, layer `overlay`, exclusive zone -1, **no keyboard**
   unless `crossModifier` is set (see below).
2. The pointer enters it: `Told::Begin`, with the height. **It is not locked yet.** At the end of the screen it stops by itself, and relative motion goes on telling how far the hand pushes. Does it leave the strip: over.
3. It crosses. In this order: ask for the lock (`zwp_locked_pointer_v1`), ask for the keyboard (`exclusive`), ask for the desktop's own shortcuts (`zwp_keyboard_shortcuts_inhibitor_v1`), then wait for the keyboard to
   come (`wl_keyboard.enter`). If the lock is not there by then, it is taken away and asked for once more. **If there is still none after 30 ms, the strip grows over the whole screen** (sway 1.9): the pointer then moves on it,
   unseen, and no program here gets anything. If the keyboard is not there within 1 s, or the pointer has left the strip: `Told::Lost`, home. The reason for this order stands in "Found before the start". No `sync` before the crossing.
4. Giving back: lock and shortcuts go, the strip is small again if it grew, keyboard `none`, then a `sync`. Its answer is `Told::Home`. The pointer may still lie in the strip, and nothing "enters" then, so an outward motion there counts as a new touch.
5. `unlocked`, the keyboard leaves, the strip is `closed`, or the inhibitor says `inactive`: the desktop took the input back, `Told::Lost`.
6. Screens change: new strips. Nobody is asked, so no `Told::Anew`.

The surface, the seat and the reading of the socket come from `virtual_input.rs`: `flush`, `step`, `sync` and `Output` move to a small module that both use. **`Late` and `Reader` are not used here:** they are for input that waits
to be written, and a capture writes only a few requests. If the desktop does not answer a giving back within 1 s (`RELEASE`, as at the portal), the connection is dropped, which gives everything back.

**A held button** stays at home by itself on sway and labwc: while a button is held, they keep the pointer with the program where it was pressed, and a strip is not entered. Not promised by the protocol, so it is tried on each desktop.

**Refused for KDE:** strips there, too. KWin has all five protocols, and nobody would be asked. But KDE asks on purpose, and the portal is proven. It stays the way out if step 1 stops (see "Stop here").

**`crossModifier`** ("cross only while Control is held"): Wayland tells the state of Control only to who has the keyboard. So **only if it is set**, the strip takes the keyboard at the touch already, not at the crossing.
What is typed while the pointer lies at the edge then goes nowhere; the docs say it. Who has not set it notices nothing: all keys go home until the crossing.

**Keys that are held at the crossing** stand in the list of `wl_keyboard.enter`. They are not sent to the other computer, as they were pressed for a program here. Their release comes to us, and is dropped, as the other computer
never saw a press. Control, Alt, Shift and Super count for `crossModifier`, but are not sent either: to use one over there, press it there. That is what our portal code does. On the way home the other computer lets go of all
that was pressed there, and the program here gets the keyboard with the list of what is still held.

### Our own events

`Told::Input` carries `Motion`, `Modifiers` or an `EventKind` from `lane.rs`, in place of `input_event::Event`. Two translations become one.

## The steps

Each is a pull request of its own, useful alone, and nothing has to follow it. Lines without tests; sizes estimated, but for step 2: there the prototype of 04f was measured.

| | What | Lines | `deskweaved`, today 5,293,512 |
|---|---|---|---|
| 1 | **KDE through our own portal code**, with the height | about +70 | to be measured |
| 2 | **GNOME 51.0 and unknown versions, too. The portal part of the library goes**, with `ashpd` | about +30, -20 | **-503 KB** (measured) |
| 3 | **Strips. `input-capture`, `input-event` and `allow-git` go** | about +450, -250 | less, to be measured. 12 packages less |

**Step 1** also brings a test on a real KDE into CI, beside `gnome`: Fedora 45 in a container, when `kvm` changes, about 3 minutes. The harness exists (`desk.py` of the tries of 04f), about 200 lines.
The height is there with the pull request for GNOME. KDE only needs the tries, and the two sentences in the docs that name it.

**Step 2** is small, but it takes something away: see "Decided". With it goes the abort at the end after the portal was started anew.

**Step 3** also: `tests/deps.rs` forbids both names; `deny.toml` loses lan-mouse in `allow-git`; the log filters, `docs/architecture.md` and `docs/features.md` are put right. `licences.txt` is made from the tree.

**After step 3 nothing of Lan Mouse is in Weave.** The licence stays GPL-3.0-only all the same: 32 source files carry "Derived from TwinDesk", `wayland_capture.rs` among them, and the app uses Slint under the GPL. That is the rest of #59.

## What must be tried, and where

**First, before any of the 450 lines,** with small programs that are thrown away:

1. KDE 6.7.4 in the harness of 04f, with the library: does it start, ask and capture? Half a day.
2. On it, with our portal code: the way there, the portal killed, the lock screen.
3. sway 1.9 and labwc: the order of lock and keyboard from step 3 above. Half a day.

Done on 26 December; what they show stands below in "Found before the start".

Then "library" and "ours" always side by side before each pull request. The bare pointer 100 rounds, all else 20.

| Step | Where | What |
|---|---|---|
| 1 | Fork: KDE 6.8 (Fedora 45), **6.7.4 (Debian 14)**, 6.6 (Ubuntu 26.04, Leap 16.1) | away and back, all four edges; a panel that hides itself at the edge; KWin's own actions at edges and corners; scaling 1.25 and 1.5; two screens of different height; new edge and new screen on the same session, and whether it asks; the token; a place in `Release`; wheel, Shift, Super |
| 1 | the same | seven kinds of drag as in 04e, early and late: what crosses with the button held, what hangs. Whether XWayland tells it there as on GNOME |
| 1 | the same, "killed" above all on 6.7.4 | portal, KDE's part and Weave killed and stopped while the pointer is away; the lock screen, by hand and by itself after a while; Meta+Shift+Escape |
| 2 | Fork: GNOME 51.0 (Ubuntu 26.10) and 51.2 | the drags of 04e; a new edge; the portal started anew, and Weave ends with code 0 |
| 3 | Container here: sway 1.9. Fork: sway 1.10 to 1.12, labwc 0.7 and 0.20 | all of the first two rows; scaling 1.5; sway stopped 3 s and killed; a lock screen; a full screen program; a click on the last pixel right after coming home; crossings with `crossModifier` and with a key held |
| 3 | Fork: KDE 5.27 (Ubuntu 24.04), whose portal has no InputCapture | strips, away and back |
| 3 | Fork, half a day for all of them: Hyprland, niri, COSMIC | away and back, a key, a held button. Hyprland with two screens: it was reported to lose a lock at another screen ([4464](https://github.com/hyprwm/Hyprland/issues/4464)). If one does not start without a screen, it stays "not tried" |

In every pull request afterwards: step 1 with the pretended portal of 04e, which gets a KDE without a saved permission and one whose edges cannot be set again; step 3 with a client in `tests/kvm/sway.rs` that watches what home gets.
Tests of their own: `crossModifier` set and not set, a key held at the crossing, its release after it.
Planted mistakes, at least: no `Enable` after new edges; GNOME's name on KDE; **strips after a refusal, and after a portal that is silent**; the lock asked for at the touch, and only after the keyboard came; no second request
for the lock; keyboard taken at the touch without `crossModifier`; a held key sent over; no `Home` without the `sync`; the strip at the inner edge of two screens; `unlocked` not noticed.

## What can go wrong

| What | Then |
|---|---|
| The desktop never locks the pointer (strips) | the strip grows over the screen. If the keyboard does not come either, each crossing ends after 1 s at home; after three in a row the app says "not possible on this desktop" |
| The desktop hangs while the pointer is away | nothing moves here, as with every program. Giving back has 1 s, then the connection goes, and home has all when the desktop goes on |
| Weave hangs while the pointer is away | portal: the desktop's own keys. **Strips: no way out by the protocol if the desktop has no such keys**; sway: another console. As today |
| Weave dies | the desktop takes strips and lock away with the connection |
| Another program has an `exclusive` layer, too (a start menu, a lock screen) | the desktop chooses one. If the keyboard leaves us: `Lost`, home |
| No inhibitor (labwc, river, Mir) | the desktop's own shortcuts work here, also while the pointer is away: Alt+Tab changes the program on this computer |
| Two programs share an edge, or a panel lies there | the last pixel of an edge that leads somewhere is ours, as today. A panel can still be clicked beside it |
| KDE answers `Release`, but keeps the input | as on GNOME: when the input stops counts, not the answer; then the socket, then the session |

## Limits that stay

- Touchpad gestures do not cross. Neither way tells them.
- One seat: with two mice and two pointers on one computer, only the first can cross.
- KDE 6.4 of Leap 16.0: the same code, untried unless the tools get it to run. 6.3, 6.6, 6.7 and 6.8 were tried.
- **KDE: a held button does not stay at home.** With the library and with our code 10 of 10 crossed. KDE does not say that a button is held. As today; 07c looks at it.
- GNOME 51 loses a drag at the edge now and then, with every way that was tried. Without a capture none hangs. The cause seems to be in GNOME: it hides the pointer while the input is captured. Not proven.
- What is held in a program of Wayland is known only on GNOME 46 to 50 (the strip of 04e), and on sway and the like if the tries show it.
- GNOME, two screens: somebody who comes in from another computer can arrive at the wrong height if the pointer here lies right at the outer edge of the other screen. GNOME stops it at our own line (found with the height).
- Fine wheels, Num Lock and layouts: as in 04f.

## Stop here

- **Step 1:** two working days for the tries that are left. If, on 6.8 or 6.7, fewer than 100 of 100 crossings and ways back of the bare pointer work, or the input does not come home after a killed portal or for a lock screen, or more than
  10 drags in 140 hang above what hangs with the library, and the cause is not found in that time: KDE keeps the library, step 2 does not come, and we ask again whether strips are the way for KDE.
- **Step 2:** 9 and 19 of 140 hung in two tries, so one try of 140 says little. It is tried with 280 rounds on 51.0. More than 55 that hang: it waits for Ubuntu 26.10 to get 51.2.
- **Step 3:** three working days until 100 of 100 of the bare pointer, and 20 of 20 of all else, on sway 1.9, 1.12 and labwc. If not, the library's layer shell stays. The 503 KB of step 2 are won by then.
  The prototype of 04e managed 18 of 20 there. **Why the two failed was never written down**. The tries of 26 December fit: on sway a lock that is asked for before the keyboard is there never comes, not even later.
- None of the steps changes the queue, the rules of a push or `Repair`. If one needs to, it is too big: back to this plan. The place in `Captured::Push` and what `on_injected` in `sending.rs` makes of it are not
  meant: the height needs both, and the pull request for GNOME has done it.

## Found before the start

Tried on 26 December in containers on machines of the fork, with the pretended hand of each desktop, the released library beside our code, 20 rounds each. "Our code" is `edge_portal.rs` with KDE's name in it, and three lines for 6.3 (below). The lock is KDE's own; only the program that asks for the password was replaced by one that waits.

**KDE**

| | 6.3.6 (Debian 13) | 6.6.7 (Ubuntu 26.04) | 6.7.4 (Debian 14) | 6.7.5 (Ubuntu 26.10) | 6.8.4 (Fedora 45) |
|---|---|---|---|---|---|
| over and home, library | 20 of 20 | 20 of 20 | 20 of 20 | 20 of 20 | 20 of 20 |
| the same, our code | 20 of 20 | 20 of 20 | 20 of 20 | 20 of 20 | 20 of 20 |
| at the right height, over and home, our code (library: only when it is the middle by chance) | all | all | all | all | all |
| each of the four edges set anew on the same session, 5 times there and back | all | all | all | all | all |
| KDE's own part is killed: home, and it works again by itself | 0.05 s, yes | 0.05 s, yes | 0.05 s, yes | 0.05 s, yes | 0.05 s, yes |
| the portal is killed: home, and the app says why | not tried | 0.05 s | 0.05 s | 0.05 s | 0.05 s |
| the screen is locked by hand: the input is home, nothing goes to the other computer, and it works again afterwards | yes | yes | yes | yes | yes |
| Meta+Shift+Escape: home at once, and it works again | yes | yes | yes | yes | yes |

- **With the library,** when KDE's part is killed or Meta+Shift+Escape is pressed, the input is home as quickly, but Weave says for ever that it controls the other computer, and nothing goes over any more (6.7.4 and 6.8.4).
- After the *portal itself* was killed, `control` has to be turned on again, with our code as with the library. On 6.7.4 the library does not even bring the pointer home; ours ends KDE's session itself, and does.
- One of the two is **stopped** and hangs (6.7.4 and 6.8.4). The portal: ours brings the pointer home by itself after 2.7 s. KDE's own part: it stays away, but the app says so and names the keys, and Meta+Shift+Escape brings it home. The library brings it home in neither case and says nothing; the keys work there, too.
- **Weave** itself is stopped: Meta+Shift+Escape. Killed: home after 0.04 s.
- Nobody is asked again for a new edge. Whether the permission is kept over a start: not tried yet.
- 6.3 leaves `barrier_id` out. Without the three lines for it ours does not cross there at all.
- What the tools were missing before: the package `kwin-common` on Debian 13 and Ubuntu, else KWin has no InputCapture, and the library quietly takes strips there. And `modprobe vgem` on the machine.
- KDE 5.27.11 (Ubuntu 24.04): its portal has no InputCapture and says so ("unknown method"). The library takes strips: 20 of 20 over and home, nobody is asked.

**Strips:** a program of 120 lines, 20 crossings for each order, 10 steps of the mouse, a key and a click after each. "Yes" is 20 of 20 with nothing at home, "no" is 0 of 20.

| | sway 1.9 | sway 1.10.1 | sway 1.12 | labwc 0.7.1, 0.8.3, 0.20.2 |
|---|---|---|---|---|
| lock at the touch, keyboard at the crossing | no | no | no | yes |
| lock, then keyboard | no | no | no | **yes, 0.15 ms** |
| keyboard, then lock | no | yes | yes | no |
| **lock, then keyboard, and the lock once more when the keyboard is there** | no | **yes** | **yes** | **yes**, never needs the second one |
| **the strip grows over the screen, no lock** | **yes, 0.3 ms** | yes | not tried | yes, but the first step of the mouse is still seen at home |

- sway 1.9 gives a layer surface no lock at all, also not 30 times in a second, with strips of 1 and 2 pixels. **Today's library fails there, too:** 10 of 10 go over, 5 come home, and in the other rounds the program here gets the keys.
  On sway 1.10 and 1.12 the library does 10 of 10 both ways. So the grown strip is a gain for Ubuntu 24.04, about 15 lines. It should be one see-through pixel, stretched (`wp_viewporter`), and not a picture as big as the screen.
- The height is told at the touch, and relative motion goes on at the edge while the pointer cannot (15 of 15 steps). Keys go home until the crossing.
- Coming home after `sync`: the program here has keyboard and pointer again in 20 of 20, each time and everywhere.
- Keys that are held: the strip gets their list, then their release; on the way home the program here gets the list of what is held then.
- A held button: the strip is not entered. After it is let go, sway enters it at once, labwc with the next step of the mouse.
- labwc has no inhibitor for its shortcuts, sway has.

## Decided

26 December:

1. **GNOME 51.0 and unknown newer versions get our own code** when the library goes. The loss is named in the docs: 9 and 19 of 140 drags hung in two tries, against 4 of 140 with the library; of files out of X11 programs
   4 of 20 against 7 of 20. The library's edge was dead after another computer had come in through a new one (3 of 3). **GNOME 45 and 47 become "not possible"**, with a plain sentence. 04e part 3 opens ours from 51.2 on; step 2 only takes that lower limit away.
2. **Step 2 is not merged before KDE 6.6 or 6.7 has been tried.** Ubuntu 26.04 and 26.10 have those, and after step 2 there is no way back to the library. **Both have been, on 26 December,** as far as "Found before the start" goes. What is left are drags, panels, scaling and two screens.
3. **KDE goes through the portal.** It wants to be asked, and the first try worked. Strips, which would never ask, stay the way out if step 1 stops.

## Sources

- [InputCapture portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.InputCapture.html), versions 1 and 2; [libei](https://libinput.pages.freedesktop.org/libei/)
- [layer shell](https://wayland.app/protocols/wlr-layer-shell-unstable-v1), [pointer constraints](https://wayland.app/protocols/pointer-constraints-unstable-v1), [relative pointer](https://wayland.app/protocols/relative-pointer-unstable-v1),
  [shortcuts inhibitor](https://wayland.app/protocols/keyboard-shortcuts-inhibit-unstable-v1), [xdg-output](https://wayland.app/protocols/xdg-output-unstable-v1), with their tables of desktops
- KDE bug [523515](https://bugs.kde.org/show_bug.cgi?id=523515); [xdg-desktop-portal-hyprland 1.4.0](https://github.com/hyprwm/xdg-desktop-portal-hyprland/releases/tag/v1.4.0)
- How sway and labwc deal with a lock and the keyboard: told by the reviewer of this plan in own words. Whoever writes step 3 does not open their sources. KWin: [D13492](https://phabricator.kde.org/D13492)
- The tries: 04e ("GNOME 51", "Tried again on GNOME 51.2"), 04f (sizes; KDE run 51777385810)
