# 04f: A Linux computer on Wayland is controlled by our own code

## Goal

- On Wayland, Weave moves the pointer and types without `input-emulation`, a library of Lan Mouse under the GPL. Part of issue #59.
- What the library does wrong today is right afterwards: keys that stay pressed, a pointer that appears in the wrong place.
- **Nobody is asked again** after the update. The permission that GNOME or KDE gave stays good.

This plan does not make the Linux program free of Lan Mouse yet: `input-capture`, for the edges, stays until **04g** (below).

Nothing is copied from Lan Mouse, TwinDesk or another GPL project. Their sources were not opened for this plan, and are not
opened for the code. What was used is under "Sources".

## What people see

| | Before | After |
|---|---|---|
| The pointer comes in from the other computer (all of Wayland) | it appears where it was last | at the edge, at the height where it left |
| The desktop hangs for some seconds while somebody types | **a key can stay pressed**, the next keys are lost | everything arrives, in order |
| The computer was locked and unlocked (GNOME) | it cannot be controlled until the switch in the app is turned off and on | step 3: works again at the next crossing, without a question |
| sway, labwc, Hyprland without a keyboard of its own (a small box under the desk) | refused: "no keyboard capability" | works |
| A mouse with a fine wheel, controlling GNOME or sway | parts of a step are lost | they scroll |
| The keyboard layout is changed while Weave runs (sway) | Weave types on with the old one | follows |
| The desktop's part for permissions ends or crashes (GNOME, KDE) | Weave says "ready", and nothing moves | noticed at once, with the reason |
| The question of GNOME or KDE | once | not again. New users: once, as today |

## What the three libraries do today

At 89030ad4, paths in `crates/deskweave`.

| Library | Used in | For |
|---|---|---|
| `input-emulation` | `kvm/wayland.rs`, the whole file (237 lines): `new`, `create`, `consume`, `destroy`, `terminate`, two backends | being controlled |
| `input-event` | `kvm/mod.rs` 56, 118–146 (`op_to_event`); `kvm/wayland.rs`; `kvm/edge_portal.rs` 16, 557–643; `kvm/wayland_capture.rs` 701, 725, 854–891 | the type of an event: motion, button, wheel, key, modifiers |
| `input-capture` | `kvm/wayland_capture.rs` 19–22, 255–258, 322, 341–344, 927–1062 and tests from 1076 | the edges, everywhere but on GNOME 46 and 48 to 50 |
| All | `bin/deskweaved.rs` 32–40, 100–107 (log filters); `Cargo.toml` 25, 26, 32, 72–74; `deny.toml` (`allow-git`); `tests/deps.rs` 33–35, 114 | |

Release build, one try each; the last two rows with empty stand-ins of our own for the library.

| `deskweaved` | Bytes | Packages |
|---|---|---|
| Today | 5,472,440 | 126 |
| **After this plan** | **5,272,520 (-200 KB)** | 125 |
| 04g, first half: KDE's edges by our own portal code | 4,769,520 (-503 KB more) | 124 |
| 04g, whole: no Lan Mouse, with a layer shell of our own | about 4,670,000 | 112 |

So most of the weight is in `input-capture` and what it brings (`ashpd`, `futures`, `tempfile`, `tokio-util`).

| Own memory (RssAnon), one thread in all of them | Today | Own code |
|---|---|---|
| GNOME 50, ready / in use | 780–796 / 828–844 KB | 712–720 / 772–780 KB |
| KDE Plasma 6.8, ready | 792 KB | 716–724 KB |
| sway 1.9, ready / after typing | 624–632 / 656–660 KB | **692–700 / 752–756 KB** |
| GNOME and KDE, from "allow" to ready, with a saved permission | 11–20 ms | 10–24 ms |
| sway, the same | 4–9 ms | 4–9 ms |

On sway it takes about 70 to 100 KB more: it reads the keymap of the computer to know the modifiers. Accepted, for right keys.

## What was tried

A prototype (about 1,000 lines) beside the program of today, driven by a pretended other computer. A Wayland client writes down
what it gets. Containers here for sway and labwc; machines of GitHub for GNOME Shell and KWin without a screen.

| | Library | Own code |
|---|---|---|
| Enter at the right edge, a quarter down: sway 1.9, 1.12, labwc 0.20, GNOME 46, 48, 50, 51, KDE 6.8 | not moved (labwc not tried) | at 1279, 180, everywhere |
| Motion, buttons, both wheels, Shift, Caps Lock, right Alt | right | the same |
| **Desktop stopped 3 to 9 s, 30,000 moves, S pressed and let go, D pressed and let go** (sway, GNOME 46 and 50, KDE) | **S stays pressed, D is lost**, "ready" | all of it arrives, and the pointer ends at the right place |
| Half a step of the wheel, twice | nothing on GNOME and sway; right on KDE | right on GNOME and KDE; on sway one step at the second |
| Permission of the library, then our code (GNOME 46, 48, 50, 51, KDE 6.8) | | **no question**, ready after 10 to 17 ms |
| Next starts with our own token | | no question |
| GNOME locks (46, 48, 50, 51) | noticed after 2.8 s | after 0.2 to 1.5 ms; f and the button are let go |
| Opened while it is locked | | refused, **no question, and the token stays good** |
| The portal is killed | not noticed | after 0.2 to 6 ms |
| The part of GNOME or KDE behind it is killed | not tried | after 57 to 302 ms |
| The portal does not answer at the start | still "starting" after 42 s | a reason; each question has a limit of 10 s |
| The right is taken away, or the service killed, with f and a button held | killed: let go. Taken away: not tried | f and the button are let go, both |
| 40 changes between two layouts that are set up (GNOME 46, 50) | follows | follows |

**Found, and not ours:** GNOME Shell **46** crashes when the *list* of layouts changes while any program may type through the
portal: 2 of 2 tries with the library, 3 of 3 with our code, within the first six changes. 48, 50 and 51 took 40 changes. Changing between
layouts that are set up is safe on 46, too. Nothing to do here; it goes into `docs/architecture.md`.

## The way

```mermaid
flowchart LR
    P["other computer"] --> M["kvm/mod.rs"] --> W["kvm/wayland.rs<br/>order, and a queue<br/>while the desktop hangs"]
    W --> V["virtual_input.rs<br/>sway, labwc, Hyprland, niri, ..."]
    W --> R["remote_desktop.rs<br/>GNOME, KDE: portal, then libei"]
```

Which one: the two Wayland protocols first, then the portal, as today.

| Desktop | Virtual pointer | Virtual keyboard | Way |
|---|---|---|---|
| sway, labwc, Hyprland, niri, Wayfire, river, Cage, Mir | yes | yes | protocols |
| GNOME, KDE | no | no | portal |
| COSMIC, Treeland | no | yes | portal, if it has one. Half of it is not used: no keyboard without a pointer |

**One queue for both (`Late`).** Nothing is written while the desktop does not read. Then moves are added up to one, and keys, buttons
and wheels wait in order. More than 1,000 of them: the connection is closed, and the desktop lets go of everything. This is why no
key is lost: `wayland-client` itself has room for 4 KB and drops what comes after.

**sway and the like.** Our own keyboard needs a keymap and must say itself which modifiers are held. It takes the keymap
that the desktop uses, hands it on as it is, and follows when it changes. From its text come the bits of Shift, Control, Alt, Super,
right Alt, Caps Lock and Num Lock: libxkbcommon writes keys as names (older) or numbers like `0xffe1` (newer), so both are read. If Shift is
not found, the usual bits count. Without any keyboard a plain US keymap is used. The text itself is not kept, only a hash: 130 KB less.

**GNOME and KDE.** `CreateSession`, `SelectDevices` (keyboard and pointer, `persist_mode` 2, the token), `Start`, `ConnectToEIS`, over our own D-Bus helpers from
`edge_portal.rs`. Then libei with `reis`, which is in the program already. No new package.

- Both desktops give three devices: relative pointer, absolute pointer with the screens as regions, keyboard with its own keymap.
  The absolute one is there without a screen cast. It is used only for `enter`.
- We send key codes. The desktop turns them into letters with **its** layout, and knows the modifiers itself. As on X11.
- Parts of a wheel step: GNOME drops them in `scroll_discrete`. They go out as `scroll` with a twelfth of the value; GNOME 46, 50 and 51
  then report the same 60 of 120. KDE understands them, so they stay there.
- A paused device: the desktop has let go of everything. We forget what was held and press nothing again.

**The token.** Ours lies in `control.token` in the data folder, mode 0600, beside `capture.token`. If it is missing, the old one is read:
`$XDG_CACHE_HOME/lan-mouse/remote-desktop.token` (or `~/.cache`), one line. Each is good for one `Start`, which brings the next.
The new one is written first, to the disk; then the old file is deleted, **only the file**: the folder may belong to a real Lan Mouse. After a refusal the file stays.
Going back to an older Weave asks once.

**One session for both directions? No.** Controlling is the portal `InputCapture`, being controlled `RemoteDesktop`: two
sessions, two questions, two tokens. They share the code for D-Bus, not more. As decided in 04e.

## Steps

Each is a pull request of its own, and useful alone. Lines without tests.

1. **sway and the like (about 620).** `kvm/virtual_input.rs` (+520, 60 of them a table), `kvm/wayland.rs` with `Late` (+60), `mod.rs` and `sending.rs`
   (+40: `Backend::next_here` says that the desktop ended; only Windows uses it today). `wayland-protocols-wlr` and `-misc` become our own dependencies; both are in the
   tree. `input-emulation` stays for `libei` only.
2. **GNOME and KDE (about 400, and 240 fewer).** `kvm/remote_desktop.rs` (+330), helpers of `edge_portal.rs` become `pub(super)`, token. `input-emulation` goes. `tests/deps.rs` then
   forbids it. `op_to_event` goes. `architecture.md` 143, 222, 282–284, 346, 359–366, 377–407 are put right.
3. **Comes back after a lock (about 80).** When GNOME ends the session, Weave asks once, a second later, whether the screen is locked (`org.gnome.ScreenSaver`, `GetActive`).
   If so, the next `enter` opens it again with the token, waits 1 s at most, and goes on. `look_for_permission` does the same on a Mac (`mod.rs`, at `TYPE_KVM_ENTER`).
   While it is locked the portal refuses without a question, so it is tried at each crossing, 2 s apart. Nothing runs at rest. The app says "the screen was locked, comes back by itself".
   If it was not locked, somebody stopped it by hand, and it stays stopped, as today. **Asking for the lock was not tried**; it is the first thing to do in this step.

Our own type for events in place of `input_event` is **not** a step here: as long as `input-capture` stays, it comes along anyway.

## 04g: the rest, a plan of its own

It is not small enough to belong here. `input-capture` can go when each desktop that still uses it has something else:

| Desktop | What is needed | Known so far |
|---|---|---|
| KDE | `edge_portal.rs`, which has a switch for GNOME only | **Tried once: with the switch open, 20 of 20 ways back on Plasma 6.8 work, as with the library.** Not tried: going away, held buttons, several screens, older Plasma. -503 KB |
| sway, labwc, Hyprland, ... | our own layer shell | 04e: prototype 18 of 20; about 83 KB, the library's takes 25 |
| GNOME 51 | the cause of its hanging drags | open since 04e |
| GNOME 47 and unknown versions | a decision: own code, or no edges | 47 stood still in 04e; it is out of support |

KDE first: it is a small change with most of the gain. The test for it exists now (see "Tests").

**After 04g the Linux program contains nothing of Lan Mouse.** Then, before the licence *could* change:

- `deny.toml`: `allow-git` for lan-mouse and `GPL-3.0-or-later` go; in `packaging/about.toml` too. `licences.txt` is made from the tree and follows by itself.
- **The app uses Slint, under GPL-3.0-only *or* a free licence with conditions *or* a paid one.** Today we take the GPL. Another licence for Weave needs another choice there. Issue #59 does not
  say this yet.
- The parts that follow TwinDesk closely (9 files in #59, part 2) are written anew. The list has to be made again: 27 source files carry the label "Derived from TwinDesk", 22 when the issue was written.
  `wayland.rs` has none, and gets none.

Whether the licence changes is the owner's decision, and not part of this.

## What can go wrong

| What | What happens |
|---|---|
| The other computer goes away with keys held | as today: `mod.rs` lets go of what it pressed. Not touched |
| The service is killed | the desktop lets go: tried on all. sway 1.9 sends no "button up", but the pointer leaves the program; the same with the library |
| The desktop hangs | `Late`, see above. The service goes on and answers in under 7 ms |
| It hangs, and the other computer goes away | the letting go waits in the queue too. It is never dropped: more than 1,000 closes the connection |
| The session is ended (lock, "stop" in the bar of GNOME, log out) | noticed at once, everything forgotten, the reason in the app. Step 3 brings it back after a lock |
| Stopped by hand in the bar of GNOME | stays stopped until the switch in the app is used, as today. The libei connection does not say why it ended, so step 3 asks for the lock |
| The portal never answers | 10 s for each question; only the user's own answer has no limit. The service goes on meanwhile |
| Two sessions with one name, right after a restart | `CreateSession` again for 2 s at most |
| The token is broken or refused by the desktop | it asks, as on the first start |
| A keymap we cannot read | the usual bits; letters are right in any case |
| Writing the token fails | works until the next start, which asks. One warning |
| Screens change | new regions and outputs come by themselves; held keys are not touched |

## Tests

| What | Where | A mistake planted there must be found |
|---|---|---|
| Keymaps: names, numbers, Caps as Control, German with right Alt, no Shift, cut off, 0 bytes | unit, two small files as samples | reading only names; the part before the first `[` |
| `Late`: moves add up, keys stay in order, the end at 1,001 | unit | a move that overtakes a click; a release that is dropped |
| **sway 1.9 without a screen, with a client that watches** | `tests/kvm.rs`, job of today. Today it only checks that Weave *refuses* there | no `modifiers` after Shift; not placed at `enter`; wheel without its step |
| The same, desktop stopped 3 s, S and D | the same | writing without looking whether there is room |
| sway killed | the same | no `next_here` |
| A pretended portal and a libei server on a pair of sockets: token old, new, broken, refused; late, silent, closed; paused with keys held; region missing | `tests/kvm_portal.rs`, as for 04e | old file deleted before the new one is written; mode 0644; a held key pressed again after a pause |
| **GNOME 46**: a way in and back (is there), and now a key, a button, the wheel, lock, a second start without a question | `scripts/gnome-desktop-test.py`, about 40 s more | token not saved; the end not noticed |
| GNOME 48, 50, 51 and KDE 6.8 | by hand on a branch `try/`, for steps 2 and 3. KDE belongs into CI with 04g | |

**By hand, with the app only:** control a GNOME computer that had an older Weave: no question comes. Type with a held Shift, scroll,
drag a window. Lock it, unlock it, cross again. Change the layout in the top bar and type y and z.

## Risks and what is not proven

- KDE only on Plasma 6.8.4. 6.3 (Debian 13) and 6.6 (Ubuntu 26.04) refused both programs in this harness, with the library as well, so nothing is known about them.
  A change of the layout did not reach KWin there either.
- Hyprland, niri, Wayfire, COSMIC and more than one screen were not tried. Regions of two screens are only in the pretended portal.
- A real lock screen: tried was the switch inside GNOME that its lock screen uses.
- After 3 s of a stopped GNOME or KDE and 30,000 moves the service keeps about 30 MB, **with the library as well**. On sway it does not. Real mice send a tenth
  of that. Where it lies was not looked for; worth a small issue.
- Each change of the *list* of layouts makes GNOME 46, 48 and 51 ask again whether Weave may capture. That is 04e's part, and rare.

## Not worth it

- The `Notify...` calls of the portal in place of libei: no room to see that the desktop hangs, and no placing without a screen cast.
- A keyboard only, for COSMIC. `uinput`: needs root.
- Asking `libxkbcommon` for the modifiers: a C library more, for one mask.

## Sources

- [RemoteDesktop portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.RemoteDesktop.html) version 2, [libei](https://libinput.pages.freedesktop.org/libei/),
  [virtual pointer](https://wayland.app/protocols/wlr-virtual-pointer-unstable-v1) and [virtual keyboard](https://wayland.app/protocols/virtual-keyboard-unstable-v1) with their tables of desktops,
  the xkb text format; `reis`, `wayland-client`, `wayland-protocols-*` (MIT). From GNOME and KDE only their behaviour, no source.
- Runs in the fork (branch `try/04f-driven`, deleted): 51770908821 and 51772322060 (first tries, GNOME 46 and 50), 51773443111 (GNOME 48, 50, 51), 51774429231 and
  51775165949 (layouts, stopped desktop), 51775718280 (locked), 51777429899 (wheel), and for KDE 51776587825 and 51777385810 (way back)
- 04a, 04b, 04e, issue #59
