# 07c: Dragging files over the edge

Revision 2, after a review. Folders are now a plan of their own, `07d-folders.md`, and are built first. Two tries come
before any code, see "Step 0". The section "GNOME" is open until its try has answered.

## Goal

Take files or folders in the file manager, push them over the edge like the bare pointer, and let go: they are on
the other computer. It needs 07d, 04b, and for a Mac part 2 of 04c. Phones are not part of it.

**Our own code** (issues #59 and #60). They override the port rules in `AGENTS.md`: nothing here is ported. TwinDesk only
shows what the feature does, its edge cases and limits. Formats and rules come from the documents under "Sources".
Nothing new uses the lan-mouse libraries. No new dependency.

## What people see

| Step | The computer they come from | The computer they go to |
|---|---|---|
| Drag to the edge and push | the same push as without files | nothing |
| It crosses | the drag ends there, as with Escape. The files stay where they are | the pointer comes in. Linux, from part 3 on: "3 files from <name>. Let go to put them into Downloads" |
| Let go | "Sending 3 files" in the window | they arrive in the receive folder. Linux, from part 3 on: "3 files are in Downloads", with "Show in folder" |

It is always a copy, never a move, and it goes to the receive folder (`docs/architecture.md`, section 5), not into the
window under the pointer. Until the button is let go on the other side nothing is sent.

| What happens | Result |
|---|---|
| The button is let go before it crossed | an ordinary drop at home |
| Escape on the other side | nothing is sent, the pointer stays there. The other computer does not get the Escape |
| Back home with the button held: edge, keys, emergency keys, lost link | nothing is sent. The drag does not go on at home: start again |
| Scroll Lock while carrying | the pointer stays on that computer, as always. Letting go sends |
| Shift, Ctrl, Option, Alt, Cmd or Super is held | it does not cross. With them Escape means something else (Force Quit, the next window) |
| The other computer may not get files, or cannot take a folder | it does not cross. The drag goes on at home, and the window says why |
| `send` says no at the drop (a file is gone, 16 transfers wait, `files` was just denied) | nothing is sent, and the window says why |
| Lost link or full disk after the drop | the transfer fails with its reason, no half file is left (07) |
| A text, or what is no file yet (a picture out of a web page or a mail) | it does not cross |
| macOS asks whether Deskweave may read the Desktop | it asks at the first push, while the pointer is at home. The next push crosses |

## How it works everywhere

1. **Look only at the edge.** When a drag pushes at an edge, ask the system what is dragged. No watching, no timer.
2. **Three answers.** *Nothing is dragged*: the pointer crosses as today. *These files*: go on. *Anything else*, a text, a
   list that is too long, no answer in time: it does not cross. A doubt never counts as "nothing".
3. **Ask everything that can say no:** may this device get them, is it linked, can they be read, can the input be taken,
   is a modifier held.
4. **End the drag at home:** is the button still held? Escape. Wait until the drag **is seen to have ended**. Is the
   button still held? Only then the pointer crosses. If the end is not seen, it stays at home and nothing is sent.
5. **Carry** the list of paths. The other computer does not hear of the held button: it would click there, and a held
   button blocks the way back.
6. **On the release:** `Files::send`, once. It checks the paths again.

Steps 4 and 5 are the heart of it. A drag left waiting at home would drop its files with the next click, in whatever is
under the pointer, and a file manager would move them. Even after a crash of ours.

What is left: if the button is let go between the look at it and Escape, the program in front gets one Escape without a
drag. That is a gap of about a millisecond, and nothing crosses then.

**A drop needs a release of the left button without a press.** If a press comes first while carrying, the button was let
go somewhere between, and the list is forgotten. Other buttons go to the other computer as always.

**Who does what.** The new `kvm/carry.rs` is pure: nothing, asked, ending (1 s at most), carrying. Each question has a number;
an answer to an older drag is thrown away. `Crossing` says once that the push is complete. All that follows goes past
it, or its rest of 250 ms after `Cross` would hold the drag back. `kvm` does not import `files`: `daemon.rs` gives it two
functions, "may these go to this device?" (a new `Files::check`, which also opens the first file, because on a Mac
only that brings the question of the system) and "send them".

## macOS

Any program can read the drag pasteboard, and the event tap of 04c is there. A held button is known, so whatever is not
a file stays at home as today. Two things are open: whether Escape ends a drag of Finder, and **what tells us that it has
ended**. The pointer is moved to the middle of the screen when it crosses, and the release is passed on to the Mac. So
if Escape did nothing, Finder would drop the files there. Best guess for the sign: during a drag the window server
shows its picture in a window at the level `kCGDraggingWindow`, and the list of windows gives the level without any
permission. Try A5.

If there is no sign: a transparent window of our own takes the drop at the edge, as any program may. Then no Escape is
needed, and the end is certain. It runs in a helper for that moment only, as the daemon has no AppKit loop.

## GNOME (open until try B has answered)

The portal tells that the pointer is at the edge, then motion, keys and buttons, but nothing about a drag. From
Mutter's source, the same in 46.2 (Ubuntu 24.04), 48.4 and 50.0:
- **The edge also counts during a drag,** and each event goes to the capture before the drag gets it.
- **The files can be read.** Mutter offers the drag of a Wayland program to X11 programs as `XdndSelection`. When the
  drag is over, it still owns the selection, but refuses.
- **Escape ends the drag without a drop,** if it gets to the drag. While we capture, it comes to us instead.

**The three answers here.** Only a selection that **Mutter** owns counts. An X11 program may keep an old one for hours; that
is the same as none. Mutter is known by its window: same X client as `_NET_SUPPORTING_WM_CHECK`. Then `TARGETS` is asked:
refused is "nothing", `text/uri-list` is "files", all else is "anything else".

**A fault of today, without files.** This capture never says that a button is held. So a window, a text or a file crosses
today as a bare pointer, and the drag waits at home for the next click. If the try confirms it, the repair is a change of
its own in plain `kvm`, before part 2 and useful without it. It must also cover windows, which have no `XdndSelection`, and
drags of X11 programs. What the capture does see is a release without a press.

**The order.** "Give back, then Escape" is a race: giving back goes over D-Bus, Escape over another socket, and the pointer
is 1 pixel inside and still pushed, so the edge captures again at once. The try measures these, each many times and
with the hand pushing on:

| Order | Why it could be sound | What it needs |
|---|---|---|
| a. Give back, a step inwards, Escape; both on one socket | the pointer is away from the edge when Escape comes | nothing new |
| b. Give back with a place further inside (`cursor_position` of `Release`) | one call for both | our own capture (#59); today's library picks the place |
| c. `Disable` the capture, Escape, `Enable` it | no edge can capture meanwhile | the same |

In each the list is asked again: only when Mutter refuses it has the drag ended. If our capture sees the Escape, it was
too early. **If none is sound every time, drags from GNOME fall away,** and "Send files" and the menu stay the way.

Escape goes out through what injects input when this computer is controlled. So a drag crosses only **if some device may
also control this computer** (`kvm-receive`). Else the window says so (`drag_needs_control`); we do not ask for it.

## Other systems

**To** any computer it works from part 1 on: for the receiver these are ordinary files. **From** KDE and sway: after our own
capture (#59). **From** X11: later, when somebody asks.

## Step 0: two tries, before any code

On branches that are not merged. The answers go into this plan, and then it is reviewed again.

**A. GitHub's Mac** with simulated input, then once by hand on the owner's Mac. The drags come from Finder and from a small
Swift program that prints how its drag ended. A second one prints each key that it gets.
1. Post Escape during a drag, then let go over another Finder window. Is the file still in its place? **Who got the
   Escape?** With the source in front, with another program in front, and with Option and with Cmd held.
2. Does `changeCount` of the drag pasteboard change with each drag of a file, and not with a drag of a window?
3. Is the held button read correctly right before and right after Escape, also if it is let go between?
4. Does reading the drag pasteboard bring a question of the system? Apple speaks only of the general one.
5. **What tells that the drag has ended?** Log every 5 ms, with Escape, a drop, and Escape ignored: windows at the level of
   drags, the pasteboard, the button. How long after Escape does the sign come?

**B. GNOME Shell 46 without a screen** on GitHub's Ubuntu (branch `try/gnome-drag`): the capture during a drag; the list and
its time to answer; text and X11 drags, and what they leave behind; the orders above, counted; the held window.

| Answer | What follows |
|---|---|
| A1: Escape goes to the program in front, not to the drag | the drag crosses only if its source is in front, or our own window takes the drop |
| A1 no, or A5 without a sign | our own window. One PR more, before part 1 |
| A2 no | the daemon reads the count with each press of the button at home, one wake-up for each click |
| A4 yes | it reads the list only when the push is complete, and the documentation says what is asked |
| B: no order is sound, or the list cannot be read | no drags from GNOME, part 2 falls away |
| B: a held window or file crosses | the repair in plain `kvm` first |

## The parts

Each is one PR and usable by itself. The numbers are changed lines without tests, estimated.

**Part 1: from a Mac (about 450).**
- `kvm/carry.rs` (new), `kvm/mod.rs`, `kvm/sending.rs`: as above. `files/send.rs`: `Files::check`. `daemon.rs`, `features.rs`,
  `Cargo.toml` (`drag`, and the pasteboard feature of `objc2-app-kit`, which is there).
- `kvm/capture.rs`, `kvm/macos_capture.rs`: "a drag pushes", "end it", "it has ended". `why_not` is asked before Escape.
- `kvm/mac_core.rs`: at home the tap also gets `leftMouseDragged`, only while a neighbour takes files. Still no click and no
  key is seen at home. The first event of a drag is reported once, and the daemon reads `changeCount`. If it is
  still the same at the edge, no files are dragged.
- `kvm/mac_drag.rs` (new): the count, the file URLs (Finder's `/.file/id=` form becomes a path), Escape without modifier
  flags and with our mark, the button, the sign of A5.
- Why a drag did not cross, or was refused at the drop: in `lastEnd`, which the window shows already. New words in
  `words.rs`, the test list in `answers.rs` and `06-window.md`: `too_many`, `drag_keys`, `drag_no_end`, `drag_no_file`. The
  others are there (`is_folder`, `cannot_read`, `peer_refused`). The switch in the window.

**Part 2: from GNOME (about 350), if the try allows it.** `kvm/x_drag.rs` (new) asks for `XdndSelection` with `x11rb`, outside the
loop of the daemon: it goes on while the answer is on its way. At most 4 MiB, 100 ms, only `file:` addresses of this
computer. One connection while the feature runs: silent, but it keeps XWayland running, as our clipboard does.
`kvm/sending.rs`: the first report of a push asks, then the order that won. Escape is an `InjectOp` of ours. One new word, `drag_needs_control`.

**Part 3: the other computer says what happens (about 200).** Linux: one pop-up when files come in; the same one changes when
they have arrived, or says why not. "Show in folder" asks `org.freedesktop.FileManager1`. It needs `icon`, which has the code
for pop-ups. As the sender: a pop-up with the reason when a drag did not cross. A Mac shows it only in the window until
plan 18; Finder does not come up by itself, it could take the keys that somebody is typing.

## On the wire

A drop is a normal `kdeconnect.share.request`, or `deskweave.files.folder` of 07d. Part 3 adds one optional field, which others
ignore: `files` in `deskweave.kvm.enter`, how many come along, 1 to 10 000. What this device then sends while it drives this
computer, or within 10 s after, counts as the drop.

## Limits

- Who gets a drag can end it with `return`, and then nothing is sent. It cannot ask for a file, and until the drop it
  learns only how many come.
- 10 000 paths, 4 MiB, as in 07. A folder counts as one; its limits are in 07d. `Files::check` never looks into a folder.
- Pop-ups: one for each drop and one in 10 s, on both sides. Logs never have a name.

## Switch

| Id | Cargo feature | Section | Default | Needs | Word |
|---|---|---|---|---|---|
| `files-drag` | `drag` = `files` + `kvm` | `files` | off | `files-send` | `drag`, not for phones: "send it files by dragging them over the edge" |

- **A word of its own.** `files` stays what it was, so nobody gets more than he allowed. `drag` brings `files-send` along, as its
  text says, and **never** the control of the mouse: `kvm-send` is not in "needs". Without it no pointer crosses, so no
  drag either. The answer of `allow <device> drag` says that `control` is missing, and the window shows the same.
- So the rule "what a feature needs is in the same section" stays, and its test, too.
- Devices with `files` and `control` do not get it by themselves. The window offers it once.
- The administrator can lock it. Off: the tap at home sees no drags, and there is no X11 connection.
- Documents: `docs/protocol.md`, `docs/architecture.md` (what the tap sees, the X11 connection), `docs/features.md`, wiki.

## Budgets

- At rest: no thread, timer or wake-up more. During a drag away from the edge: on a Mac the thread of the tap, and the
  daemon once for each drag. Elsewhere nothing.
- GNOME: a push without files costs one question, and the bare pointer crosses no later: the push takes longer.
- Looking for the end of a drag: only after Escape, for 1 s at most.
- At most 2 MiB for 10 000 paths, given back at the drop. `deskweaved`: at most 25 KiB more for each part.

## Tests

| Part | By automation |
|---|---|
| 1, pure | Every row of the table of obstacles. A press before the release sends nothing; one drop sends once; the release of another button is no drop. The held button and Escape never reach the other side. An answer that comes after the drag. The button let go before, during and after Escape. No sign of the end. Each modifier. Emergency keys, Scroll Lock and a lost link while carrying. A second drop while 16 transfers wait. The 250 ms after `Cross` |
| 1, switch | `allow files` grants neither `files-drag` nor `kvm-send`; `allow drag` grants no `kvm-send`, and nothing to a phone |
| 1, GitHub's Mac | The Swift program drags a file and a folder to a test peer: the bytes arrive, the original stays, its drag ended without a drop, no other program got the Escape. Coming home, and `kill -9` while carrying: nothing is moved |
| 2, pure | The order, Escape that comes back to us, no answer, a list over 4 MiB |
| 2, real | GNOME Shell without a screen: 1 file, 10 000 files, a text, a window, no drag, an old selection of an X11 program (a bare push crosses, no Escape is sent), a slow source. The dialog of the portal cannot be answered there, so the whole way is tried by hand |
| 3 | A fake notification service: the texts, one pop-up only, nothing from a device that does not drive us, 100 drops in a second |

**By hand, from the window, no commands.** Part 1: one file, 50 pictures, a folder and a 5 GB video from the Mac to Linux; let
go at home; Escape; back home with the button held; no network while carrying; `files` denied on the other side. Each
time: is every original where it was? Part 2: the same from Linux to the Mac, and a window and a text against the edge.
Part 3: is it clear where the files went?

## Left out, and why

- **Into the folder or window under the pointer.** The other computer would have to start a real drag, and it breaks the
  rule of the receive folder. "Show in folder" gives real files to drag on from. Decide again after using part 3.
- **Dragging out of the computer that is controlled,** back over the edge. It needs a packet of its own. Until then use
  the mouse of that computer, or its "Send files".
- **Promised files** (Photos, mail), moving, a picture of the file at the pointer, and going on with the drag at home after
  coming back.

## Sources

- Apple: [drag pasteboard](https://developer.apple.com/documentation/appkit/nspasteboard/name-swift.struct/drag),
  [window levels](https://developer.apple.com/documentation/coregraphics/cgwindowlevelkey), [alert](https://mjtsai.com/blog/2025/05/12/pasteboard-privacy-preview-in-macos-15-4/) (quoted)
- [InputCapture portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.InputCapture.html).
  It does not say what happens to a drag, so the source decides, read only for the behaviour. Mutter 46.2:
  [capture](https://gitlab.gnome.org/GNOME/mutter/-/blob/46.2/src/backends/meta-input-capture-session.c), [events](https://gitlab.gnome.org/GNOME/mutter/-/blob/46.2/src/core/display.c), [drag](https://gitlab.gnome.org/GNOME/mutter/-/blob/46.2/src/wayland/meta-wayland-data-device.c), [selection](https://gitlab.gnome.org/GNOME/mutter/-/blob/46.2/src/x11/meta-x11-selection.c)
- [XDND](https://www.freedesktop.org/wiki/Specifications/XDND/), [ICCCM](https://www.x.org/releases/current/doc/xorg-docs/icccm/icccm.html), [EWMH](https://specifications.freedesktop.org/wm-spec/latest/), [FileManager1](https://www.freedesktop.org/wiki/Specifications/file-manager-interface/)
