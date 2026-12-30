# 04f: A Linux computer on Wayland is controlled by our own code

> **Built**, all three steps, and so is [04g](04g-own-capture-everywhere.md). "Today" means the time before.

## Goal

- On Wayland, Weave moves the pointer and types without `input-emulation`, a library of Lan Mouse under the GPL. Part of issue #59.
- What the library does wrong today is right afterwards: keys that stay pressed, a pointer that appears in the wrong place.
- **Nobody is asked again** after the update. The permission that GNOME or KDE gave stays good.

This plan did not make the Linux program free of Lan Mouse yet: `input-capture`, for the edges, stayed until **04g**.

Nothing is copied from Lan Mouse, TwinDesk or another GPL project. Their sources were not opened for this plan, and are not
opened for the code. What was used is under "Sources".

## What people see

Step 1 is GNOME and KDE, step 2 the way back after a lock, step 3 sway and the like.

| | Before | After |
|---|---|---|
| The pointer comes in from the other computer (steps 1 and 3) | it appears where it was last | at the edge, at the height where it left, also with several screens |
| The desktop hangs for less than 5 s while somebody types (1, 3) | **a key can stay pressed**, the next keys are lost | everything arrives, in order |
| It hangs for longer (1, 3) | the same | the pointer goes back to the other computer. What was typed may be lost: only what fitted into the socket before still arrives, and mouse movement fills it. Nothing stays pressed. The next crossing works |
| The computer was locked and unlocked (GNOME) | it cannot be controlled until the switch in the app is turned off and on | step 2: works again at the next crossing, without a question |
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
| `input-capture` | `kvm/wayland_capture.rs` 19–22, 255–258, 322, 341–344, 927–1062 and tests from 1076 | the edges, everywhere but on GNOME 46, 48 to 50 and 51 from 51.2 on |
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

"Everywhere" below means these: sway 1.9 and 1.12, labwc 0.20, GNOME Shell 46, 48, 50 and 51, KDE Plasma 6.8. Nothing else.

A prototype (about 1,000 lines) beside the program of today, driven by a pretended other computer. A Wayland client writes down
what it gets. Containers here for sway and labwc; machines of GitHub for GNOME Shell and KWin without a screen.

| | Library | Own code |
|---|---|---|
| Enter at the right edge, a quarter down: sway 1.9, 1.12, labwc 0.20, GNOME 46, 48, 50, 51, KDE 6.8 | not moved (labwc not tried) | at 1279, 180, everywhere |
| Motion, buttons, both wheels, Shift, Caps Lock, right Alt | right | the same |
| **Desktop stopped 3 to 9 s, 30,000 moves, S pressed and let go, D pressed and let go** (sway, GNOME 46 and 50, KDE) | **S stays pressed, D is lost**, "ready" | all of it arrives, and the pointer ends at the right place |
| Half a step of the wheel, twice | nothing on GNOME and sway; right on KDE | right on GNOME, KDE and sway |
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

**One queue for both (`kvm/late.rs`).** Nothing more is written when the desktop does not read and its socket is full. Then moves are added up to one, and steps of the wheel along one axis too, back to the last key, button
or way in; keys and buttons wait in order. What does nothing there anyway is not kept (a held key that repeats, Caps Lock).

**After 5 s it gives up** (and at 10,000 inputs, only to guard the memory: nobody types so many). Who sees a frozen desktop stops typing, and what was typed could go to another program when it wakes up. So only the letting go of
what the desktop holds stays in the queue, and the other computer gets its pointer back (`return`). The connection stays. While the desktop hangs, each new crossing
is sent back. When it goes on, nothing is pressed, and the next crossing works, with no token and no switch.

Typing alone needs half a minute to fill the socket: it holds about 280 inputs, small as they are. So the 5 s also count for what is written and not read yet, and Linux says whether there is any
(`TIOCOUTQ`). What is in the socket cannot be taken back. While the desktop hangs no timer runs: Weave waits until the socket can be written, and for the end of the 5 s. When all
is well it looks once, 5 s after the last input.

**sway and the like (step 3).** Our own keyboard needs a keymap and must say itself which modifiers are held. It takes the keymap that the desktop uses, hands it on as it is, and follows when the
keymap changes. From its text come the bits of Shift, Control, Alt, Super and right Alt: libxkbcommon writes keys as names (older) or numbers like `0xffe1` (newer), so both are
read. Rare modifiers and locks are left out, unless a sample needs them. The text itself is not kept, only a hash: 130 KB less.

- **Only the keymap of a whole keyboard counts.** The desktop also sends the keymap of any other virtual keyboard: after `wtype x` ours had one key left (tried on sway). A whole one has Shift
  on code 42 or 54, and a symbol on the rows of digits and letters. Else the last good one stays, and without any a plain US one.
- Several layouts in one keymap: the first one is used. That is a limit, and a test records it.
- Caps Lock follows `enter`, as on X11: our own `modifiers` say it. Num Lock is not touched: it belongs to the computer whose keys are used, and the keypad sends its own codes.
- At the end the queue is written out, and one `sync` is waited for, 2 s at most, as `x11.rs` does. libwayland drops what is unread when somebody hangs up, and wlroots 0.17 does not let go of
  buttons by itself. If Weave is killed (`SIGKILL`) with a button held there, the button stays: a known limit.

**GNOME and KDE (step 1).** `CreateSession`, `SelectDevices` (keyboard and pointer, `persist_mode` 2, the token), `Start`, `ConnectToEIS`, over our own D-Bus helpers from
`edge_portal.rs`. Then libei with `reis`, which is in the program already. No new package.

- Both desktops give three devices: relative pointer, absolute pointer with the screens as regions, keyboard with its own keymap.
  The absolute one is there without a screen cast. It is used only for `enter`, with `landing_point` of `crossing.rs` and all regions.
- We send key codes. The desktop turns them into letters with **its** layout, and knows the modifiers itself. As on X11.
- Parts of a wheel step: GNOME drops them in `scroll_discrete`. They go out as `scroll` with a twelfth of the value; GNOME 46, 50 and 51
  then report the same 60 of 120. KDE understands them, so they stay there.
- A paused device: the desktop has let go of everything. We forget what was held and press nothing again.
- At the end the socket is closed: both let go of what is held, also if they read it only later.

**The token.** Ours lies in `kvm-restore-token` in the data folder, mode 0600, as `docs/architecture.md` always said. Each is good for one `Start`, which brings the next.
Since plan 04e, part 3, it is forgotten when nobody may control this computer any more, but not for a pause.
The library kept its own in `$XDG_CACHE_HOME/lan-mouse/remote-desktop.token` (or `~/.cache`), mode 0644, one line. **It may belong to a real Lan Mouse.** So it is read only if there is none of ours and
control was on already when the new version started for the first time; else an empty file of ours says "do not look there". The new one is written first, to the disk; then the old file is
deleted, only the file. After a refusal it stays. Going back to an older Weave asks once.

**One session for both directions? No.** Controlling is the portal `InputCapture`, being controlled `RemoteDesktop`: two
sessions, two questions, two tokens. They share the code for D-Bus, not more. As decided in 04e.

## Steps

Each is a pull request of its own, and useful alone. Lines without tests.

1. **GNOME and KDE (about 500).** `kvm/remote_desktop.rs`, `kvm/late.rs`, `Backend::next_here` says that the desktop ended or hangs (until now only Windows used it), the token, several screens.
   Helpers of `edge_portal.rs` are shared. `input-emulation` stays for sway only, without its portal half.
2. **Comes back by itself (about 350).** The next crossing opens it again: after a lock, after a refusal while locked (the service started on a locked screen), and after the portal has gone. Only
   "ended, and not locked" stays off: somebody stopped it by hand.
   - `kvm/again.rs`. The crossing starts the opening in the background, as the switch does (`start_receiving`), but straight through the portal, after a look whether it is locked. It is never cancelled: a token is good for one `Start`. The `enter` is kept for 500 ms at most, then comes `return`; if it is still opening then, the app says that the desktop may be asking.
     Nothing waits inside `handle_packet`. Only with a saved token, so that no question ever comes up by itself.
   - Whether it is locked, asked for 0.7 s after the end, as GNOME says it only a moment later: `GetActive` of `org.gnome.Shell`, elsewhere of `org.freedesktop.ScreenSaver` (KDE). Not longer: a stop by hand, and then a lock in that time, counts as a lock.
     The end itself tells no difference: the same `Closed`, without a reason (seen on GNOME 46, 50 and 51 on the bus; "locked" came 0.3 s after it). At a lock the capture of GNOME ends in the same
     moment, at a stop by hand it does not; but there is one only while this computer may control another one. So the clock stays.
     Not logind: the two that were tried both answer, and its "no" says nothing where a desktop does not tell it. See "Tried with a real lock screen".
   - It is opened only if the desktop says that it is **not** locked: so nothing reaches a lock screen that did not before. Where nobody can tell, it stays off, and the app says so. Off means: until `be-controlled` itself is allowed again, or goes from off to on. Another setting does not open it.
   - A sentence for each case in the app, plain, no raw text of a program.
3. **sway and the like (about 520), then `input-emulation` goes.** `kvm/virtual_input.rs`. `wayland-protocols-wlr` and `-misc` become our own dependencies; both are in the
   tree. `op_to_event` goes, `tests/deps.rs` forbids the library. `docs/architecture.md` is put right.
   - Both ways share the queue and the waiting for a desktop that hangs (`Reader` in `kvm/late.rs`): what each has of its own is only how it writes one input.
   - The parts of a fine wheel go out as those of a touchpad (`axis_source` continuous), a whole click as a click: the protocol knows no parts of a click.
   - No question comes on these desktops, so `be-controlled` is the only gate. Without that right Weave does not connect to the desktop for this at all.
   - Tried: sway 1.9, 1.10, 1.11 and 1.12 with all tests; labwc 0.7 and 0.20 with all but the one with two screens, which gives orders to sway.
   - When the desktop ends, Weave notices at once and says so. It does not come back by itself: the next desktop starts a new session, and Weave with it.

### Tried with a real lock screen (step 2)

GNOME 46, 48, 50, 51 with their own lock screen (a pretended login manager, else GNOME has none; locked over D-Bus and by `loginctl`), and KWin 6.8 with its own.

| | GNOME 46, 48, 50, 51 | KDE 6.8 |
|---|---|---|
| A lock ends the control | yes | **no**: what comes goes to the lock screen, as before |
| `GetActive` says "locked" | up to 0.3 s **after** the end; on 46 at once | at once |
| Hint of logind (46 and 50; no logind in the containers) | right, a little earlier | not tried |
| `org.gnome.ScreenSaver` | works too, but starts a program of 33 MB. So GNOME Shell is asked itself | |
| Opened while locked | refused, no question, token stays good | works, as before |
| Two crossings while locked | `return`, "locked", after 1 to 5 ms | the same, if the portal was killed meanwhile |
| First crossing after it | in after 9 to 20 ms (227 once), pointer and keys arrive | |
| Service started on the locked screen, unlocked, crossed | in after 10 to 18 ms | was never off |
| Portal killed, also while locked, crossed | in after 36 to 122 ms | 11 to 40 ms |
| Stopped as the bar of GNOME does it | stays off | not tried |
| The part of the desktop behind the portal killed | stays off: it looks the same as "stopped by hand" | the same |
| Question for the control in all that | none | none |
| Question for the capture ("Capture Input") | **once after each lock**, at the first crossing (on 51 sometimes twice). The lock ends that session, too, and it has no token before part 3 of 04e. **With part 3, on 51.2: none** | none |

**Found, not ours:** GNOME Shell 46 crashed once in a thread of its own when it was locked, in 1 of 5 runs with two to five locks each.

The size of the program after each step:

| `deskweaved`, release | Bytes |
|---|---|
| Before | 5,478,216 |
| Step 1 | 5,330,976 (-147 KB; the repairs after the review add 3 KB) |
| Step 2 | 5,334,808 (+19 KB; step 1 was 5,315,464 by then, with what others had changed) |
| Step 3 | 5,293,512 (-41 KB; one package less) |

Our own type for events in place of `input_event` is **not** a step here: as long as `input-capture` stays, it comes along anyway.

## 04g: the rest, a plan of its own

It is [a page of its own](04g-own-capture-everywhere.md) now, and built. What stands here was written before it.

It is not small enough to belong here. `input-capture` can go when each desktop that still uses it has something else:

- **KDE first**, by `edge_portal.rs`: tried once, 20 of 20 ways back work on Plasma 6.8. Not tried: going away, held buttons, several screens. 503 KB less.
- **sway and the like**: a layer shell of our own (04e: prototype 18 of 20). About 100 KB less, and 12 packages.
- **GNOME 47, 51.0, 51.1 and unknown versions**: the cause of the hanging drags on 51, and a decision about the others.

**After 04g the Linux program contains nothing of Lan Mouse.** Then, before the licence *could* change:

- `deny.toml`: `allow-git` for lan-mouse and `GPL-3.0-or-later` go; in `packaging/about.toml` too. `licences.txt` is made from the tree and follows by itself.
- **The app uses Slint, under GPL-3.0-only *or* a free licence with conditions *or* a paid one.** Today we take the GPL. Another licence for Weave needs another choice there. Issue #59 does not
  say this yet.
- The parts that follow TwinDesk closely (9 files in #59, part 2) are written anew. The list has to be made again: 32 source files carry the label "Derived from TwinDesk" on 30 December 2026, 22 when the issue was written.
  `wayland.rs` has none, and gets none.

Whether the licence changes is the owner's decision, and not part of this.

## What can go wrong

| What | What happens |
|---|---|
| The other computer goes away with keys held | as today: `mod.rs` lets go of what it pressed. Not touched |
| The service is killed | the desktop lets go: tried on all. sway 1.9 sends no "button up", but the pointer leaves the program; the same with the library |
| The desktop hangs | the queue, see above. The service goes on and answers in under 7 ms |
| It hangs, and the other computer goes away, or its right is taken away | the letting go waits in the queue too. It is never dropped |
| It hangs, and Weave is turned off or ends | the socket is closed, and the desktop lets go when it reads that |
| KDE or GNOME 51 hangs or its portal was started anew, and Weave ends | all is let go. Weave left with an abort, as before, because `input-capture` ended too late; 04g has removed that library |
| The session is ended (lock, "stop" in the bar of GNOME, log out) | noticed at once, everything forgotten, the reason in the app. Step 2 brings it back after a lock |
| Stopped by hand in the bar of GNOME | stays stopped until the switch in the app is used, as today. The libei connection does not say why it ended, so step 2 asks for the lock |
| The portal never answers | 10 s for each question; only the user's own answer has no limit. The service goes on meanwhile |
| The part of the portal that is GNOME's or KDE's has just been started | `CreateSession` again for 2 s at most, every 50 ms |
| Another computer takes over through another edge, on GNOME 50 | our jump to the new edge can begin a capture at the old one, which the new edges then end. The portal says nothing about that, and Weave took it for a portal that hangs. Now the end that libei tells counts |
| Weave ends in the first milliseconds of a start | the token can be used up without a new one, so the desktop asks once more. The library had this, too |
| The token is broken or refused by the desktop | it asks, as on the first start |
| A keymap we cannot read, or of half a keyboard (step 3) | the last good one stays, or plain US |
| GNOME 46, and somebody adds or removes a keyboard layout while Weave may control | GNOME itself can crash, with the library as well. Changing between layouts that are there is safe. In `docs/architecture.md` |
| Writing the token fails | works until the next start, which asks. One warning |
| Screens change | new regions and outputs come by themselves; held keys are not touched |

## Tests

| Step | What | Where | A mistake planted there must be found |
|---|---|---|---|
| 1 | The queue: adding up, order, 10,000, 5 s, scrolling for longer than that, only what is held is let go | unit | a move that overtakes a click; a release that is dropped |
| 1 | A pretended portal and a libei server: token old, new, refused, not ours; silent, closed, gone; paused with a key held; two screens of different height; hanging for a moment, for too long, with too many keys; the other computer, the right or the switch gone meanwhile | unit | old file deleted without the new one; mode 0644; no notice of the end; only the first screen |
| 2 | The pretended portal, with a lock that is told later or never; refused while locked, and by the user; no token; the portal gone, slow or silent; the other computer, its right or the switch gone meanwhile; another computer comes | unit | opened while locked, or without a token; a `leave` that is not heard; an `enter` kept for ever; two openings at once |
| 1 | Thousands of packets at once are done in few turns, so they do not stay in memory | unit | one packet for each turn |
| 1 | **GNOME 46**: a way in and back (is there), and now the place, a key, a second start without a question | `scripts/gnome-desktop-test.py` | token not saved |
| 1, 2 | GNOME 48, 50, 51 and KDE 6.8 | by hand on a branch `try/`. KDE is in CI since 04g | |
| 3 | Keymaps: names, numbers, Caps as Control, German with right Alt, no Shift, cut off, 0 bytes, one key, two layouts | unit | reading only names; the part before the first `[` |
| 3 | sway with a client that watches: place, also on a second screen with a scaling of 1.5, keys with Shift, Caps Lock, wheel; stopped for a moment and for more than 5 s; killed; **a second virtual keyboard sends a keymap with one key, then we type**; a German one while Shift is held; a held button and the switch, or the service, turned off | `tests/kvm/sway.rs`, job of today | no `modifiers` after Shift; no `sync` at the end |

**By hand, with the app only:** control a GNOME computer that had an older Weave: no question comes. Type with a held Shift, scroll,
drag a window. Lock it, unlock it, cross again (step 2). Change the layout in the top bar and type y and z. **Restart the computer**, and cross again: no question. KDE had errors there
([480235](https://bugs.kde.org/show_bug.cgi?id=480235)), and its tokens are short (22 characters).

## Risks and what is not proven

- KDE only on Plasma 6.8.4. 6.3 (Debian 13) and 6.6 (Ubuntu 26.04) refused both programs in this harness, with the library as well, so nothing is known about them.
  A change of the layout did not reach KWin there either.
- Hyprland, niri, Wayfire and COSMIC were not tried. On sway two screens were tried; on GNOME and KDE they are only in the pretended portal.
- On sway and the like the number keys at the right of a keyboard are arrows until Num Lock is pressed on the other computer: these protocols do not tell whether it is on.
- A real lock screen on a real computer, with a password and a login manager. If the token is not good any more, the crossing makes the desktop ask: nobody can know that before.
- After a lock, the control of *other* computers from this one starts again only when this one was controlled, or the switch is used. That is 04e's part: from GNOME 51.2 on it begins again at the unlock.
- After 3 s of a stopped GNOME or KDE and 30,000 moves the service kept about 30 MB, with the library as well. **Found:** the link reads thousands of packets in one turn, and only one was done in
  each, so they piled up between the two (`event_rx`), 1 KB each. A paired computer could do that on every system. Put right in step 1.
  If each step is slow, they still pile up: with eight busy programs on two processors 1 to 28 MB in 16 tries, so no test measures the memory. 80,000 packets of the
  wheel took 600 MB. For a real end the link would have to read more slowly.
- GNOME stops the pointer at the border between two screens, beside its panel.
- **Put right, but for the dead edge:** on GNOME 51 and KDE the mouse part stopped answering `kvm` status after somebody came in through another edge, on main as well. Found on GNOME 51.0 and 51.2:
  the library asks the user again for a new edge, and its `create` (in `Library::watch`, `wayland_capture.rs`) returns only after the answer. Until then the whole mouse part waited. After it
  the edge took nothing any more in 3 of 3 runs. With our own capture opened for 51.2 it answered within 2 ms each time, 35 times in through all four edges. KDE was not tried again.
  Now the library is asked in the background, unless this computer drives another one just then: on 51.0 each of 45 answers came within 3 ms. The edge is still dead afterwards, which was
  the library's part. 04g has replaced it.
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
