# 04g: Our own capture everywhere, and Lan Mouse goes

## Goal

- Each Wayland desktop gives its edges to our own code: `input-capture` and `input-event` go, and with them the last code of Lan Mouse (issue #59).
- No desktop gets worse than today in a way that people meet often. Where one does, this plan says so, with numbers.
- The service gets about 600 KB smaller, and 13 packages less are built.

Only public protocol texts, crates under MIT or Apache, and tries. No source of Lan Mouse or of another GPL program is opened.

**Before it:** plan 04f, all three steps, and 04e part 3 (GNOME 51.2 and the saved permission, `task/04e3-capture-token`). This plan uses both.

## What people see

| When you control another computer from this one | Today | After |
|---|---|---|
| KDE, GNOME: your pointer arrives on the other computer | always in the middle of the edge | at the height where it left (step 1) |
| sway and the like: the same | in the middle | at that height (step 3) |
| KDE: Weave starts | asks each time | once, if KDE keeps the permission; to be tried (step 1) |
| KDE: another computer comes in through a new edge | asks, and the mouse part of Weave stands still, very likely until the answer, as was found on GNOME 51 | does not stand still. Whether it asks: to be tried (step 1) |
| KDE: the part for permissions ends or hangs while your pointer is away | may stay away | comes home, as on GNOME; to be tried (step 1) |
| GNOME 51.0: another computer comes in through a new edge | asks, and the edge is dead after it | works (step 2) |
| GNOME 51.0: a file or text dragged to the edge | hangs in 4 of 140 | **hangs in 9 and 19 of 140** (two tries), until the next click (step 2, decision 1) |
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
| KDE | 6.3 (Debian 13), 6.6 (Ubuntu 26.04), 6.7 (Ubuntu 26.10, Debian 14, Fedora 43), 6.8 (Fedora 44 and 45, Arch, Tumbleweed) |
| sway | 1.9 to 1.12 |

## Which way on which desktop

| Desktop | Way | Asks |
|---|---|---|
| GNOME 46, 48 to 50 | `edge_portal.rs`, as today | as today |
| GNOME 51 and later | the same, without the strip of 04e | once |
| **KDE** | **the same code**, other names | see step 1 |
| sway, Hyprland, niri, COSMIC, Wayfire, river, labwc, Mir and others with a layer shell | **`edge_strips.rs`, new** | never, as today |
| GNOME 45 and 47, Cage, Weston, others with neither | "Not possible on this desktop" | |

`wayland_capture.rs` stays above both, with its rules for a push, for held buttons and for a drag. `Inner::Library` becomes `Inner::Strips`.
Hyprland has a portal of its own since 1.4.0 (July 2026). The layer shell works on older ones, too, and asks nothing, so it comes first there, and one way is enough.

### KDE: the portal

`edge_portal.rs` worked there already in one try: 20 of 20 ways back on Plasma 6.8.4, each after 0.36 s, as with the library. **Nothing else was tried on KDE:** not the way there, no drag, no second screen. What is GNOME's in it becomes a value:

- The name of the desktop's part: `org.freedesktop.impl.portal.desktop.kde`. We wait for it at the start and end the session there if the portal is dead.
  Before Plasma 6.6.7 KDE itself does not notice a dead portal, and all input stays away ([523515](https://bugs.kde.org/show_bug.cgi?id=523515)).
- Whether edges can be set again on the same session (`again`). By the specification they can, after `Enable`. GNOME before 50 cannot. KDE: to be tried.
- The version of the desktop is not asked. An unknown KDE counts as the newest one.
- The permission: the portal has version 2 on Plasma 6.8 in Fedora 45, so the token of 04e part 3 is sent. If KDE gives none back, it asks at each start, as today.
- **Drags over the edge are not in this plan.** `Drag::is_possible` stays off on KDE. 07c takes them up afterwards.

### sway and the like: strips

Five public protocols; `wayland-client` and `wayland-protocols*` are in the tree. No new package, no thread. One more connection to the desktop, only while an edge is watched.

1. A see-through layer surface along each stretch where the desktop ends (`outer_edges` in `crossing.rs`, places from xdg-output): 1 pixel thick, layer `overlay`, exclusive zone -1, **no keyboard**.
2. The pointer enters it: `Told::Begin`, with the height. The pointer is locked (`zwp_locked_pointer_v1`), and relative motion says how far the hand pushes. Until `locked` comes no push counts, as the
   protocol promises no lock.
3. It crosses: only now the strip asks for the keyboard (`exclusive`) and for the desktop's own shortcuts (`zwp_keyboard_shortcuts_inhibitor_v1`). Before that all keys go home as if nothing was there.
4. Giving back: lock and shortcuts go, keyboard `none`, then a `sync`. Its answer is `Told::Home`. The pointer may still lie in the strip, and nothing "enters" then, so an outward motion there counts as a new touch.
5. `unlocked`, the keyboard leaves, the strip is `closed`, or the inhibitor says `inactive`: the desktop took the input back, `Told::Lost`.
6. Screens change: new strips. Nobody is asked, so no `Told::Anew`.

The surface, the seat and the reading of the socket come from `virtual_input.rs`: `flush`, `step`, `sync` and `Output` move to a small module that both use. **`Late` and `Reader` are not used here:** they are for input that waits
to be written, and a capture writes only a few requests. If the desktop does not answer a giving back within 1 s (`RELEASE`, as at the portal), the connection is dropped, which gives everything back.

**A held button** should stay at home by itself: while a button is held, Wayland desktops keep the pointer with the program where it was pressed, and a strip is not entered. Not promised by the protocol, so it is tried on each desktop.

**Refused for KDE:** strips there, too. KWin has all five protocols, and nobody would be asked. But KDE asks on purpose, and the portal is proven. It stays the way out if step 1 stops (see "Stop here").

### Our own events

`Told::Input` carries `Motion`, `Modifiers` or an `EventKind` from `lane.rs`, in place of `input_event::Event`. Two translations become one.

## The steps

Each is a pull request of its own, useful alone, and nothing has to follow it. Lines without tests; sizes estimated, but for step 2: there the prototype of 04f was measured.

| | What | Lines | `deskweaved`, today 5,293,512 |
|---|---|---|---|
| 1 | **KDE through our own portal code, and the height** on GNOME and KDE | about +90 | about +2 KB |
| 2 | **GNOME 51.0 and unknown versions, too. The portal part of the library goes**, with `ashpd` | about +30, -20 | **-503 KB** (measured) |
| 3 | **Strips. `input-capture`, `input-event` and `allow-git` go** | about +450, -250 | about -100 KB, 12 packages less |

**Step 1** also brings a test on a real KDE into CI, beside `gnome`: Fedora 45 in a container, when `kvm` changes, about 3 minutes. The harness exists (`desk.py` of the tries of 04f), about 200 lines.
The height: `Activated` tells the place already, we only throw it away. `Captured::Push` uses "there is a place" as a sign for a drag today; that has to be a field of its own first, or drags change.

**Step 2** is small, but it takes something away: see decisions 1 and 2. With it goes the abort at the end after the portal was started anew.

**Step 3** also: `tests/deps.rs` forbids both names; `deny.toml` loses lan-mouse in `allow-git`; the log filters, `docs/architecture.md` and `docs/features.md` are put right. `licences.txt` is made from the tree.

**After step 3 nothing of Lan Mouse is in Weave.** The licence stays GPL-3.0-only all the same: 32 source files carry "Derived from TwinDesk", `wayland_capture.rs` among them, and the app uses Slint under the GPL. That is the rest of #59.

## What must be tried, and where

"Library" and "ours" always side by side, 20 rounds each, before the pull request.

| Step | Where | What |
|---|---|---|
| 1 | Fork: KDE 6.8 (Fedora 45), 6.7 (Ubuntu 26.10, Debian 14), 6.6.7 (Ubuntu 26.04) | away and back, all four edges; two screens of different height; new edge and new screen on the same session, and whether it asks; the token; a place in `Release`; wheel, Shift, Super |
| 1 | the same | seven kinds of drag as in 04e, early and late: what crosses with the button held, what hangs. Whether XWayland tells it there as on GNOME |
| 1 | the same | portal, KDE's part and Weave killed and stopped while the pointer is away; the lock screen; Super+Shift+Escape |
| 2 | Fork: GNOME 51.0 (Ubuntu 26.10) and 51.2 | the drags of 04e; a new edge; the portal started anew, and Weave ends with code 0 |
| 3 | Container here: sway 1.9. Fork: sway 1.10 to 1.12, labwc 0.7 and 0.20 | all of the first two rows; scaling 1.5; sway stopped 3 s and killed; a lock screen; a full screen program; a click on the last pixel right after coming home |
| 3 | Fork, half a day for all of them: Hyprland, niri, COSMIC | away and back, a key, a held button. If one does not start without a screen, it stays "not tried" |

In every pull request afterwards: step 1 with the pretended portal of 04e, which gets a KDE without a saved permission and one whose edges cannot be set again; step 3 with a client in `tests/kvm/sway.rs` that watches what home gets.
Planted mistakes, at least: no `Enable` after new edges; GNOME's name on KDE; a crossing before `locked`; keyboard taken at the touch; no `Home` without the `sync`; the strip at the inner edge of two screens; `unlocked` not noticed.

## What can go wrong

| What | Then |
|---|---|
| The desktop never locks the pointer (strips) | no push counts, nothing crosses, and the app says "not possible on this desktop" after three touches |
| The desktop hangs while the pointer is away | nothing moves here, as with every program. Giving back has 1 s, then the connection goes, and home has all when the desktop goes on |
| Weave hangs while the pointer is away | portal: the desktop's own keys. **Strips: no way out by the protocol if the desktop has no such keys**; sway: another console. As today |
| Weave dies | the desktop takes strips and lock away with the connection |
| Another program has an `exclusive` layer, too (a start menu, a lock screen) | the desktop chooses one. If the keyboard leaves us: `Lost`, home |
| No inhibitor (labwc, river, Mir) | the desktop's own shortcuts work here, also while the pointer is away |
| Two programs share an edge, or a panel lies there | the last pixel of an edge that leads somewhere is ours, as today. A panel can still be clicked beside it |
| KDE answers `Release`, but keeps the input | as on GNOME: when the input stops counts, not the answer; then the socket, then the session |

## Limits that stay

- Touchpad gestures do not cross. Neither way tells them.
- KDE 6.3 of Debian 13, and all before 6.6: the same code, untried unless the tools get it to run.
- GNOME 51 loses a drag at the edge now and then, with every way that was tried. Without a capture none hangs. The cause seems to be in GNOME: it hides the pointer while the input is captured. Not proven.
- What is held in a program of Wayland is known only on GNOME 46 to 50 (the strip of 04e), and on sway and the like if the tries show it.
- Fine wheels, Num Lock and layouts: as in 04f.

## Stop here

- **Step 1:** two working days for the tries. If, on 6.8 or 6.7, fewer than 20 of 20 crossings and ways back work, or the input does not come home after a killed portal, or more drags hang than with the library, and the cause is not found
  in that time: KDE keeps the library, step 2 does not come, and we ask again whether strips are the way for KDE.
- **Step 2:** if more than 20 of 140 drags hang on 51.0 with what gets merged, it waits for Ubuntu 26.10 to get 51.2.
- **Step 3:** three working days until 20 of 20 on sway 1.9, 1.12 and labwc. If not, the library's layer shell stays. 503 of the 600 KB are won by then.
- None of the steps changes the queue, the rules of a push or `Repair`. If one needs to, it is too big: back to this plan.

## Decisions

| | Question | Proposal |
|---|---|---|
| 1 | **GNOME 51.0** (Ubuntu 26.10): ours with 9 or 19 hanging drags of 140, or "not possible"? | **Ours.** The library hangs, too (4 of 140; of files out of X11 programs 7 of 20, ours 4 of 20), and its edge was dead after another computer had come in through a new one (3 of 3). A hanging file goes with the next click; a dead edge needs a restart. GNOME 45 and 47: "not possible" |
| 2 | **KDE 6.6 and 6.7**: in the tries of 04f the tools did not get 6.3 and 6.6 to run. Merge step 2 if that stays so? | One day more for the tools. Then **yes if 6.7 or 6.6 works**, not with 6.8 alone: Ubuntu 26.04 and 26.10 have the older ones, and after step 2 there is no way back to the library |
| 3 | **KDE: portal or strips?** Strips would be one way for all but GNOME, and never ask | **Portal.** KDE wants to be asked, and it is proven. Strips only if step 1 stops |

## Sources

- [InputCapture portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.InputCapture.html), versions 1 and 2; [libei](https://libinput.pages.freedesktop.org/libei/)
- [layer shell](https://wayland.app/protocols/wlr-layer-shell-unstable-v1), [pointer constraints](https://wayland.app/protocols/pointer-constraints-unstable-v1), [relative pointer](https://wayland.app/protocols/relative-pointer-unstable-v1),
  [shortcuts inhibitor](https://wayland.app/protocols/keyboard-shortcuts-inhibit-unstable-v1), [xdg-output](https://wayland.app/protocols/xdg-output-unstable-v1), with their tables of desktops
- KDE bug [523515](https://bugs.kde.org/show_bug.cgi?id=523515); [xdg-desktop-portal-hyprland 1.4.0](https://github.com/hyprwm/xdg-desktop-portal-hyprland/releases/tag/v1.4.0)
- The tries: 04e ("GNOME 51", "Tried again on GNOME 51.2"), 04f (sizes; KDE run 51777385810)
