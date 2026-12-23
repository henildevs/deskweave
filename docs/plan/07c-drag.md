# 07c: Dragging files over the edge, and folders

Revision 1. Not reviewed yet (gate 0). Two tries come before any code, see "Step 0".

## Goal

Take files in the file manager, push them over the edge like the bare pointer, and let go: they are on
the other computer. And a folder can be sent as a whole, by dragging it or with "Send files".
It needs 07a, 07b, 04b, and for a Mac part 2 of 04c. Phones are not part of it.

**Our own code** (issues #59 and #60). TwinDesk shows what the feature does, its edge cases and limits, and
which cases to test. None of its code, comments or tables is copied or translated. Formats and rules come from
the documents under "Sources". Nothing new uses the lan-mouse libraries. No new dependency.

## What people see

| Step | The computer they come from | The computer they go to |
|---|---|---|
| Drag to the edge and push | the same push as without files | nothing |
| It crosses | the drag ends there, as with Escape. The files stay where they are | the pointer comes in. From part 3 on: "3 files from <name>. Let go to put them into Downloads" |
| Let go | "Sending 3 files" in the window | the files arrive in the receive folder. From part 3 on: "3 files are in Downloads", with "Show in folder" |

It is always a copy, never a move. The files go to the receive folder and nowhere else (`docs/architecture.md`,
section 5), so not into the window under the pointer.

**When something is in the way.** Until the button is let go on the other side, nothing is sent, and the
originals are never touched.

| What happens | Result |
|---|---|
| The button is let go before it crossed | an ordinary drop at home. Deskweave has done nothing |
| Escape on the other side | nothing is sent, the pointer stays there. The other computer does not get the Escape |
| Back home with the button held, by the edge, the keys or a lost link | nothing is sent. The drag does not go on at home: start again |
| Lost link or full disk after the drop | the transfer fails with its reason, and no half file is left (07) |
| The other computer may not get files, or does not take them | it does not cross. The drag goes on at home, and the window says why |
| A folder, and the other side cannot take folders | the same (`is_folder`) |
| More than 10 000 single files | the same (`too_many`): drag their folder instead |
| A window, a text, or what is no file yet (a picture out of a web page or a mail) | it does not cross, as today |
| macOS asks whether Deskweave may read the Desktop | it asks at the first push, while the pointer is at home. The next push crosses |

## How it works everywhere

1. **Look only at the edge.** When a drag pushes at an edge whose neighbour takes files, ask the system which files
   are dragged. No watching, no timer, nothing at rest.
2. **Ask everything that can say no:** may this device get files, is it linked, can the files be read, can the
   input be taken. Any "no": the drag goes on at home.
3. **End the drag at home,** with Escape. Only then does the pointer cross.
4. **Carry** the list of paths. The press of the button is not sent to the other computer: it would click there,
   and a held button blocks the way back.
5. **On the release:** `Files::send`, once. It checks the paths again.

Step 3 is the heart of it. A drag left waiting at home would drop its files there with the next click, in
whatever is under the pointer, and a file manager would move them. Even after a crash of ours.

**A drop needs a release without a press.** If a press comes first while carrying, the button was let go somewhere
between, so the list is forgotten. The same covers an old list that a system still shows after its drag.

**Who does what.** The new `kvm/carry.rs` is pure: nothing, asked, in hand (for 1 s at most), carrying. It gets the
input before `Drive` does. `kvm` does not import `files`: `daemon.rs` gives it two functions, "may these go to this
device?" and "send them". The first is a new `Files::check`: the checks of today, and it opens the first file,
because on a Mac only that brings the question of the system. `Crossing` does not change: for a drag whose files may
go, the held button does not count.

## Platforms

| From | Verdict | Why |
|---|---|---|
| **macOS** | yes, part 1 | Any program can read the drag pasteboard, and the event tap is there. Open: Escape (step 0) |
| **GNOME on Wayland** | very likely, part 2 | See below |
| X11 | yes, part 6 | The list can be read and the button is known. How a drag ends varies by program |
| KDE and sway on Wayland | later | Other rules than Mutter's, and today's capture is lan-mouse's. Again with our own (#59) |
| **To** any of them | yes, from part 1 on | For the receiver these are ordinary files |

### GNOME

The portal tells only that the pointer is at the edge, and then motion, keys and buttons. It says nothing about
a drag. But three other things are in Mutter's source, the same in 46.2 (Ubuntu 24.04), 48.4 and 50.0:
1. **The edge also counts during a drag.** `on_barrier_hit` starts the capture without a look at buttons or drags,
   and each event goes to the capture before the drag gets it. So the release comes to us.
2. **The files can be read.** Mutter offers the drag of a Wayland program to X11 programs as the selection
   `XdndSelection`, and answers whoever asks, also without a window at the pointer. Our clipboard works like that on
   GNOME already (03). GTK answers before the drop. Without a drag Mutter refuses.
3. **Escape ends the drag without a drop.**

While the input is captured, Escape would come to us and not to the drag. So when the push is complete: give the
input back, send Escape, wait until Mutter refuses the list, and cross with the next motion against the edge. The
user is still pushing, so it comes at once. If it does not come within 1 s, the list is forgotten.

Escape goes out through what injects input when this computer is controlled. So on GNOME a drag crosses only **if
some device may also control this computer** (`kvm-receive`): only then has the desktop given that right. Else the
window says so (`drag_needs_control`).

## Step 0: two tries, before any code

On a branch that is not merged, as for 04c. The answers go into this plan.

**A. GitHub's Mac** with simulated input, then once by hand on the owner's Mac. The drag comes from Finder, and from
a small Swift program that prints how its drag ended.
1. Move with the button held, post Escape at the HID level, let go over another Finder window. Is the file still in
   its place? With the source in front, and with another program in front.
2. Does `changeCount` of the drag pasteboard change with each drag of a file, and not with a drag of a window?
3. Has every event of one drag the same `mouseEventNumber`, and the next drag a new one?
4. Does reading the drag pasteboard bring a question of the system? Apple speaks only of the general one.

**B. GNOME Shell 46 without a screen** on GitHub's Ubuntu (`gnome-shell --headless --virtual-monitor 1280x720`, own
D-Bus and home folder), nobody's desktop. A script speaks to `org.gnome.Mutter.InputCapture` and `.RemoteDesktop`
directly, so no dialog has to be answered. Drag a file out of Nautilus to the edge.
1. Does `Activated` come during the drag?
2. Does an X11 client without a window at the pointer get `text/uri-list` from `XdndSelection`?
3. After `Release`, does Escape end the drag, is the list refused then, and is the file still there?
4. Does the next motion against the edge bring `Activated` again, with the button still held?
5. Does the release reach us, and does the first click after coming home work normally?
6. A window is dragged against the edge and let go during the push. By the source its release is lost, and it hangs
   on the pointer until the next click. That would be a fault of today, without files.

| Answer | What follows |
|---|---|
| A1 only with the source in front | other drags do not cross. Nearly every drag brings its program to the front |
| A1 no | a transparent window of ours takes the drop at the edge, in a helper program that runs only for that moment, as the daemon has no AppKit loop. One PR more, before part 1 |
| A2 or A3 no; A4 yes | the daemon reads the count with each press of the button at home, one wake-up for each click; it reads the list only when the push is complete |
| B1, B2, B3 or B5 no | **no drags from GNOME.** "Send files" and the menu of the file manager stay the way. Part 2 falls away |
| B4 no | the user has to push once more |
| B6 yes | a fix of its own, before part 2 |

## The parts

Each is one PR and usable by itself. The numbers are changed lines without tests, estimated. Parts 4 and 5 touch
other files than 1 to 3 and can be made at the same time.

### Part 1: from a Mac (about 400)

- `kvm/carry.rs` (new), `kvm/sending.rs`: as above. `files/send.rs`: `Files::check`. `daemon.rs`, `features.rs`.
- `kvm/mac_core.rs`: at home the tap also gets `leftMouseDragged`, only while a neighbour takes files. Still no click
  and no key is seen at home. The first event of a drag is reported once, and the daemon reads `changeCount`. If it is
  still the same at the edge, no files are dragged. Reading it late errs on the safe side: the drag does not cross.
- `kvm/mac_drag.rs` (new): the count, the file URLs (Finder's `/.file/id=` form becomes a path), and Escape with our
  mark. `objc2-app-kit` is there; `kvm` gets its pasteboard feature.
- `why_not` is asked before Escape. The release passes to the Mac as today: no drag waits for it any more.
- `"drag": {"why", "device", "at"}` in the status of `kvm`, shown in the window where it shows `lastEnd`.

### Part 2: from GNOME (about 350)

- `kvm/x_drag.rs` (new): asks for `XdndSelection` as `text/uri-list` with `x11rb`. Only `file:` addresses of this
  computer count. At most 4 MiB and 100 ms, else it counts as no drag. One connection while the feature runs on GNOME:
  silent, but it keeps XWayland running, as our clipboard does.
- `kvm/sending.rs`: the first report of a push asks, then the order under "GNOME". At most three Escapes in 300 ms. If
  the list is still there, the pointer stays at home.
- Escape is an `InjectOp` of ours. The files with lan-mouse do not change, so #59 can replace them later.

### Part 3: the other computer says what happens (about 250)

- Linux: one pop-up when files come in, and the same one changes when they have arrived, or says why not. "Show in
  folder" asks the file manager (`org.freedesktop.FileManager1`). It needs `icon`, which has the code for pop-ups.
- Mac: Finder shows the files if they arrive within 10 s of the drop, else nothing. Pop-ups come with 18.
- Linux as the sender: a pop-up when a drag did not cross, with the reason. One in 10 s at most.

### Part 4: a folder with `deskweave send` (about 450)

- `files/folder.rs` (new): the format, pure, both ways. `files/disk.rs`, `send.rs`, `mod.rs`: walking a folder, and the
  hidden folder that arrives. A folder is one item of a batch.
- **One connection for the whole folder.** One for each file would cost signatures and round trips each time, too
  much for a project folder with 20 000 small files.
- **Sending:** count first, for the display, then walk and send. Links are not followed and not sent, nor are pipes and
  devices; the transfer says how many were left out. A file that cannot be read ends the transfer.
- **Receiving:** into `.deskweave-<random>.part/` in the receive folder. When the end has come, one `rename` gives it its
  name. That refuses to replace a file or a folder with something in it; then `Photos 2` is tried. Never half a folder.
- A cancel deletes the hidden folder in the pool. The clean-up at start takes such folders, too, if nobody locks them.

### Part 5: folders everywhere (about 200)

In a drag (`Files::check` allows them if the device takes the packet below), "Send a folder" in the window, and the
entries of Nemo and Dolphin, which are only for files today.

### Part 6: from X11 (about 300)

- `x_drag.rs` again. XFixes tells once when a drag begins. From then until the button is let go, and no longer, we get
  raw button releases. So an old list never counts for a window that is moved now.
- Escape through XTest, then the normal `start`, for up to 300 ms, until the file manager has let go of the pointer. If
  it does not, the pointer stays at home, and the window says so.

## On the wire

Parts 1, 2 and 6 change nothing: a drop is a normal `kdeconnect.share.request`.

**Part 3** adds two optional fields that others ignore:
- `files` in `deskweave.kvm.enter`: how many come along, 1 to 1 000 000. For the text only.
- `"dragged": true` in `kdeconnect.share.request` and `deskweave.files.folder`. It counts only if this device drives
  this computer, or did within the last 10 s.

**Part 4** adds `deskweave.files.folder`, from `files-send` to `files-receive`, in both lists. KDE Connect has nothing
for folders. If a device does not list it, a folder is refused before anything is sent, as today. Fields: `name`
(cleaned like a `filename`), `numberOfFiles` and `totalPayloadSize` as in the share packet (the folder counts as one
file; only for the display), `payloadSize` (always `-1`) and `payloadTransferInfo`.

The payload is a row of records. Numbers are big-endian; a name is a `u16` length and UTF-8.

| First byte | Then | Meaning |
|---|---|---|
| `F` | name, `u64` size, `i64` time in ms, the bytes | a file here |
| `D` | name | a folder here, and go into it |
| `U` | | go up |
| `E` | | the end, only at the top; then the TLS close |

There are no paths, so none has to be checked. Without `E`, or with anything after it, all of it is deleted.

## Limits against a hostile peer

- **Who gets a drag** can end it with `return`, and then nothing is sent. It cannot ask for a file. Until the drop it
  learns only how many come.
- **Who sends a folder:** each name goes through `clean_name`. Inside the new folder a leading dot stays, or a `.git`
  would be broken; the folder's own name cannot start with one. Names that are equal after that get a number. Every
  file and folder is made with "must be new", so nothing is written through a link.
- Depth 100, 1 000 000 entries, 16 TiB in total, 30 s of silence. Free space and free inodes are checked at the start,
  every 16 MiB and every 1000 entries.
- Never an execute bit, and on a Mac the quarantine mark on each file. So a program of a Mac (`.app`) does not start on
  the other side, also because its links are missing. The documentation says: zip it.
- Pop-ups and Finder windows only for `dragged`, one for each drop and one in 10 s. Logs never have a name.

## Switch

| Id | Cargo feature | Default | Needs | Word |
|---|---|---|---|---|
| `files-drag` | `drag` = `files` + `kvm` | off | `files-send` and `kvm-send` for the same device | `files` |

A new `allow <device> files` includes it, and it can be denied by itself. The administrator can lock it. Off: the tap
at home sees no drags, and there is no X11 connection. Folders belong to `files-send` and `files-receive`: unused, they
cost nothing.
Documents that change with the parts: `docs/protocol.md`, `docs/architecture.md` (what the tap sees at home, the X11
connection), `docs/features.md`, wiki.

## Budgets

- At rest: no thread, timer or wake-up more. During a drag away from the edge: on a Mac the thread of the tap, and the
  daemon once for each drag. Elsewhere nothing.
- GNOME: a push without files costs one question more. A crossing with files takes at most 150 ms longer than without.
- Memory: at most 2 MiB for 10 000 paths, given back at the drop; at most 2 MiB for a folder of any size, as in 07.
- `deskweaved`: at most 25 KiB more for each of parts 1, 2, 3 and 6, and 45 KiB for part 4.
- For information: 20 000 files of 1 KiB in a folder, between two daemons on loopback. Aim: under 10 s on an SSD.

## Tests

| Part | By automation |
|---|---|
| 1 | Pure: every row of the table of obstacles; a press before the release sends nothing; one drop sends once; the held button and Escape never reach the other side; a count that did not change; nothing is asked away from the edge. GitHub's Mac: the Swift program drags a file to a test peer, the bytes arrive, the original stays, its drag ended without a drop. Coming home and `kill -9` while carrying: nothing is moved |
| 2 | Pure: the order of giving back, Escape, asking and crossing; no answer; Escape without effect; no second touch. Real: `x_drag.rs` against GNOME Shell without a screen, with 1 file, 10 000 files and no drag. The portal's dialog cannot be answered there, so the whole way is tried by hand |
| 3 | A fake notification service: the texts, one pop-up only, nothing for `dragged` from a device that does not drive us, 100 drops in a second |
| 4 | Pure: the format there and back, cut at every byte, each limit, `U` at the top, random bytes. Two daemons: hidden and empty files, empty folders, umlauts, 100 levels, a link to `/etc`, a pipe, a taken name. Cancel, unpairing, feature off, full disk, killed daemon half-way: nothing is left, or the next start removes it. The slow disk of 07. KDE Connect: refused |
| 5 | Files and folders in one drag, to a device with and without the new packet; the menu entries for a folder |
| 6 | Xvfb with an XDND source of our own that ends with Escape, and one that ignores it; a window moved after an old drag |

**By hand, from the window, no commands.** Part 1: one file, 50 pictures and a 5 GB video from the Mac to Linux; let go
at home; Escape; back home with the button held; no network while carrying; `files` denied on the other side. Each
time: is every original where it was? Part 2: the same from Linux to the Mac, and a window and a text against the edge.
Part 3: is it clear where the files went? Part 5: a project folder and a photo folder, both ways.

## Left out, and why

- **Into the folder or window under the pointer.** The other computer would have to start a real drag: AppKit windows in
  a program of its own on a Mac, and on Wayland only out of a window of ours. It also breaks the rule of the receive
  folder. "Show in folder" gives real files to drag on from.
- **Dragging out of the computer that is controlled,** back over the edge. It needs a packet of its own. Until then use
  the mouse of that computer, or its "Send files".
- **Promised files** (Photos, mail), moving, going on with a broken transfer, a picture of the file at the pointer, and
  going on with the drag at home after coming back.

## Open questions

Work goes on with the proposal if nobody answers.
1. **Is "always into Downloads" enough?** Yes for parts 1 to 6. Decide again after using part 3; then a plan of its own.
2. **On GNOME a drag also needs the right to control this computer.** Say so in the window; do not ask for it ourselves.
3. **May Finder come up by itself after a drop?** Yes, within 10 s: the user is looking at that screen.
4. **Links in a folder:** leave them out and say how many, instead of refusing the folder.
5. **Should devices that have `files` already get `files-drag`?** Not by themselves. The window offers it once.

## Sources

- Apple: [drag pasteboard](https://developer.apple.com/documentation/appkit/nspasteboard/name-swift.struct/drag),
  [event fields](https://developer.apple.com/documentation/coregraphics/cgeventfield), [alert](https://mjtsai.com/blog/2025/05/12/pasteboard-privacy-preview-in-macos-15-4/) (quoted)
- [InputCapture portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.InputCapture.html).
  It does not say what happens to a drag, so the source decides, read only for the behaviour. Mutter 46.2:
  [capture](https://gitlab.gnome.org/GNOME/mutter/-/blob/46.2/src/backends/meta-input-capture-session.c), [events](https://gitlab.gnome.org/GNOME/mutter/-/blob/46.2/src/core/display.c), [drag](https://gitlab.gnome.org/GNOME/mutter/-/blob/46.2/src/wayland/meta-wayland-data-device.c), [selection](https://gitlab.gnome.org/GNOME/mutter/-/blob/46.2/src/x11/meta-x11-selection.c); [GTK 4.14](https://gitlab.gnome.org/GNOME/gtk/-/blob/4.14.2/gdk/wayland/gdkdrag-wayland.c)
- [XDND](https://www.freedesktop.org/wiki/Specifications/XDND/), [ICCCM](https://www.x.org/releases/current/doc/xorg-docs/icccm/icccm.html), [FileManager1](https://www.freedesktop.org/wiki/Specifications/file-manager-interface/)
