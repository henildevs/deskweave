# 06: The window, the icon in the panel, starting at login

Revision 1. Builds on 05c and 05d. The design was chosen by the owner after several rounds of sketches. The sketches
are not in this repository; this page has their rules and numbers. What was only read and not tried is marked at the
end.

## Goal

Somebody who never opens a terminal can install Deskweave on two computers, connect them, choose what works between
them, send files, and see at any time how things are. The terminal stays complete: the window can do nothing that
`deskweave` cannot.

Four PRs, each useful alone:

| PR | Content |
|---|---|
| **06a** | what the daemon needs for it: hearing of changes, places as a whole, name and colour of a device, last seen, pause, the settings of this computer |
| **06b** | the window: connecting, the map, one device, switches, settings |
| **06c** | files, clipboard and the phone's messages in the window |
| **06d** | the icon in the panel (Linux), starting at login (both), the pop-up when somebody wants to connect |

06b and 06d touch different files and can be written at the same time, once 06a is merged.

### Left out

| Candidate | Why |
|---|---|
| The icon in the menu bar of a Mac | It has to live on the main thread of a program with an AppKit loop, and macOS shows it reliably only for an `.app`. It comes with the `.app` (18). Until then: the window. |
| Slint's own tray icon (`system-tray`) | The icon must be there while the window is closed, so it belongs to the daemon, and Slint is never linked there. |
| Pages for features that do not exist yet | The window draws rows from the table of the daemon, so a later feature adds a row and, if it runs, one line on top. |
| Other languages | Not planned now. All texts are in one file, so that it stays possible. |

## References

**TwinDesk** `1004343`: `shared/traymenu.js` (one menu, by kind; not connected: only connect, window, quit),
`linux/autostart.js` (quoting of `Exec`), `shared/ui-welcome.js` and `docs/guide/getting-started.md` (first start),
`linux/settings.js`, `shared/sidebar-model.js`. We take over behaviour, not the look: TwinDesk has a page for each
feature, we have one side for each device.

**Slint** 1.19.1: the software renderer draws paths with the feature `software-renderer-path`. It cannot draw shadows
or rotate. Dropped files reach a program only through `unstable-winit-030`, and winit 0.30 delivers them on X11 and
macOS, not on Wayland.

**StatusNotifierItem** and **com.canonical.dbusmenu**: the icon in the panel on Linux. Plasma and many panels show it.
GNOME shows it only with an extension, which Ubuntu brings along.

## Decisions

1. **A process of its own.** `deskweave-ui` in `crates/deskweave-ui`, only while the window is open. It holds no key
   and no rule: it shows what the daemon says and sends the commands that the CLI sends too. If it crashes, nothing
   that is shared stops.
2. **The daemon says that something changed, not what.** The window then asks with the commands that exist. So there
   is one description of the state, and no second protocol to keep in step.
3. **The daemon is the only writer.** Name, colour, look and all other settings are saved by it, in the files it has.
   The window has no file.
4. **Nothing moves by itself.** No animation at rest. Everything that is drawn has a cause: a change, a hand, or a
   transfer (at most four steps a second).
5. **The window never guesses.** A switch shows "working" until the daemon has answered, and stands in the middle if
   only this side allows. A device that is not connected is "Not here": we do not know whether it sleeps.

## 06a: the daemon

### Hearing of changes

`{"id": 1, "cmd": "watch"}` is answered with `{"id": 1, "ok": true, "result": {"topics": [...]}}`. From then on this
connection gets lines `{"changed": ["devices", "files"]}` and takes no further command. Topics: `devices`, `files`,
`clipboard`, `kvm`, `notifications`, `settings`, and `front` (06d: come to the front).

- One `tokio::sync::watch` channel with a counter for each topic, in `AppState`. A module calls `changes.mark(FILES)`
  where its state changes. With nobody listening that is one addition.
- Each watcher waits for the channel, writes the topics whose counter has moved, then sleeps 250 ms before it looks
  again. So a transfer costs at most four lines a second, however fast it is. No timer runs while nothing changes.
- The first line comes at once and names all topics, so that a program that starts has one way to load.
- `IDLE_TIMEOUT` (30 s) does not count for a watcher; the end of the connection does. At most 4 watchers: the fifth
  gets `bad_state`. A watcher that does not read for 5 s is closed; nothing is stored for it.

### New in what exists

| What | How |
|---|---|
| Place of all computers at once | `kvm` takes `"places": {"left": "<id>", "right": "<id>"}`: the whole map, checked as a whole (each device paired and at one edge only), saved once. Moving, changing two places and undo are the same command. `kvm place` stays. |
| Name and colour of a device | `{"cmd": "device", "args": {"id": …, "label": "Studio", "colour": "plum"}}`. Saved in its trust file as `label` and `colour`. `label`: 1 to 32 characters, cleaned as names from the network are; empty takes it away. `colour`: one of six words, anything else is an error. `devices` has both, and the CLI shows the label in place of the name and accepts it as `<device>`. |
| When it was last here | `lastSeen` (seconds) in the trust file, written when a link ends, in the write that saves `lastAddress`. |
| What runs in vain | `devices` gets, for a connected device, `"allowsHere": ["kvm-receive"]`: the features that its own lists show. From this the window knows "allowed only on one side". |
| What was copied last | `clipboard` status gets `"last": {"kind": "text", "device": "<id>" or null, "at": …}` or `"kind": "image", "width": …, "height": …`, or `"kind": "hidden"` when a password manager marked it. Never the text. |
| Showing it | `{"cmd": "clipboard", "args": {"show": true}}` answers with at most 500 characters of the last text, if it came through Deskweave and is still the last thing copied. A marked text is never shown. |
| Pause | `{"cmd": "pause", "args": {"on": true}}`, in the CLI `deskweave pause on` and `off`. `Features::allows` says no while it is on, so every link ends and starts again with only ping, the pointer comes home and transfers end, all through the code of 05c. Saved, so that a restart does not share again what somebody stopped. Choices and places stay. |
| This computer | `settings` answers and takes `name`, `look` (`system`, `light`, `dark`), `startAtLogin`, `icon` (06d) and `folder`. A new name closes the links, as each identity carries it. |

`IPC_VERSION` becomes 3. An unknown topic or field is ignored by both sides.

### Security of 06a

- The control socket is only for the same user, as before. The new part is **showing copied text**: any program of
  this user can read the clipboard anyway, so nothing is given away that was closed. The daemon keeps no second copy: it
  asks its clipboard backend at that moment. The text is not in `status`, not in a log, and not in the `watch` lines.
- A label comes from the user but is printed in commands and the log: it passes the cleaning and the rules for names in
  printed commands from 05d.
- Changing the name of this computer sends it to the network, as today at start. It is cut to the 32 characters of the
  protocol, and its forbidden characters are refused, not replaced in silence.
- `pause` wins over everything, also over `allow` during a pause.

## 06b: the window

### Program

```
crates/deskweave-ui/
  Cargo.toml, build.rs
  src/main.rs        start, one window, the event loop
  src/daemon.rs      the two connections to the control socket
  src/state.rs       answers of the daemon -> what a view shows (no Slint, plain data)
  src/words.rs       every sentence
  ui/*.slint         parts.slint, map.slint, side.slint, pair.slint, app.slint, tokens.slint
  ui/font.ttf, ui/font-license.txt
```

- Dependencies: `deskweave-core`; `serde_json` as in the workspace; `slint = "=1.19.1"` and `slint-build = "=1.19.1"`,
  `default-features = false`, features `std`, `compat-1-2`, `backend-winit-x11`, `backend-winit-wayland`,
  `renderer-software`, `software-renderer-path`, `accessibility`. For tests `i-slint-backend-testing = "=1.19.1"`. No
  tokio: the Slint loop is the main thread, one thread reads the `watch` connection, one sends commands and reads their
  answers. Both end with the window.
- On start it connects. If no daemon runs, it starts `deskweaved` from its own folder, waits for the socket for up to
  5 s, and else says so, with a button to try again. It never starts one that it finds elsewhere.
- Only one window: the second start sends `{"cmd": "window"}`; if a watcher that said `"window": true` is there, the
  daemon marks `front` for it, and the second program ends. Wayland does not let a program raise itself; there the
  window asks for attention, and that is all.
- `state.rs` is where the thinking is: `fn view(answers: &Answers, open: Open) -> View`. It is plain Rust, so nearly
  every situation is tested without a window.
- Text from devices is never interpreted: no Markdown, no links, one line, cut with an ellipsis. Slint `Text`, not
  `StyledText`.
- With `deskweave` and `deskweaved` it lies in one folder. Its version is compared with that of the daemon (`status`): if
  they differ, a line on top says that Deskweave has to be started again.

### Look

**One grid.** `--m` = 28 (window wider than 860), 22 (over 640), 18 (else). Every title, heading, text, field, list and
button starts on the left margin of its area and ends on its right margin. No own indents. A test measures it.

| Part | Rule |
|---|---|
| Window | 1060 by 640 at first, at least 380 by 480. The size is not remembered. |
| Header | 56 high. Left the title, right the buttons 32 by 32, the last one with its drawn edge on the margin. |
| Map | A neutral surface. Up to five screens: left, this one, right, above, below. **All in one size**, 16:10, so that edges and names form lines. Below each its name in the middle, with a dot: filled = connected, ring = not here, accent = needs you. |
| Shelf | Under a line at the bottom of the map: phones and computers without a place. |
| Side | 380 wide (340 under 860), in the colour of the open device, grey if it is not here. |
| Under 640 | One thing at a time: the map, or the side over the whole window, with "All devices" to go back. |
| Connecting | Two equal halves. In both the picture ends, the heading starts and the buttons stand at the same height. |

**One ribbon** runs through all screens. It is five wide curves in one world of 1100 by 720; each screen shows the
piece at its own place, so the curves run on from one screen into the next. While connecting, the same picture runs
through both halves. A half that is not found yet is grey and gets its colour when it is found.

**Colours.** Colour stands for a device, never for a mood. This computer is `slate`; the others get the first free of
`coral`, `leaf`, `sand`, `sky`, `plum` in the order of pairing, and the user can change it.

| | darkest | dark | light | lightest | side, light | text on it | side, dark | text on it |
|---|---|---|---|---|---|---|---|---|
| `slate` | `#25303c` | `#3b4d5f` | `#5d7487` | `#93a9b8` | `#20262f` | `#dfe9f2` | `#2c3541` | `#e6eef6` |
| `coral` | `#a8432b` | `#cf6547` | `#e88f6f` | `#f5c0a4` | `#ea7f5f` | `#2b0c04` | `#8a3a25` | `#ffe6dd` |
| `leaf` | `#4d6136` | `#6f8650` | `#9bb077` | `#cbd8a9` | `#c3d19f` | `#232c0f` | `#4a5829` | `#edf4d9` |
| `sand` | `#a27422` | `#c8983c` | `#e1bb68` | `#f3dda6` | `#e6c067` | `#2e2202` | `#6d5312` | `#fbeecb` |
| `sky` | `#2d5c7b` | `#4a80a2` | `#7fabc6` | `#bcd6e5` | `#a5c4da` | `#0f2838` | `#2c5470` | `#def0fb` |
| `plum` | `#653f63` | `#865a84` | `#ad84aa` | `#d8bdd5` | `#c9a7c7` | `#2c1130` | `#63405f` | `#f8e6f6` |
| not here | | | | | `#d5d9de` | `#2a3038` | `#2a3036` | `#d3dae1` |

Neutral, light and dark: window `#f4f4f2` `#232527`, text `#1e2022` `#f0f0ee`, second text `#585c60` `#afb2b7`, lines
`#e5e4e0` `#37393d`. On a coloured side everything is made of its text colour: cards 7 %, buttons 13 %, lines 20 %; the
main button is filled with it. Every text has a contrast of at least 4.5, measured in a test.

**Type.** Mona Sans (OFL), in the program: 13 small, 14 text, 28 name of the open device (weight 750, a little wide; 25
if longer than 34 characters, 23 under 640). Corners: 9 for what can be pressed, 12 for groups and the window.

**What can be pressed looks like it.** A button has a surface. No underlined words in place of buttons, no icon without
a name for a screen reader and a hint on hover.

### One device

From top to bottom, always in this order:

1. The name, and one sentence that says how things are.
2. What **runs**, each in a filled line with its own Stop. (In 06: transfers. Later: screens, sound, calls.)
3. A problem, if there is one: what it is, and the one button that solves it. At most one; the order is in `state.rs`.
4. "Send files", if allowed.
5. The choices of `offers` (05d), each a row with an icon, a name, one line and a switch. The table of the daemon
   decides which rows there are; a word that this version of the window does not know is shown with the text of the
   daemon and a neutral icon.

A switch calls `allow` or `deny`. While a link starts again (one to two seconds, 05c) the device counts as connected
for the window, so that nothing flickers: `devices` says `"returning": true` for up to 3 s after a link was closed by a
change of ours.

### Situations

All of these are drawn and have a test in `state.rs`. The words are in `words.rs`; the sentences below are the rules.

| Group | Situations |
|---|---|
| Connecting | looking; found; several found; nothing found after 20 s; type an address; no answer there; do both show this code; waiting for the other yes; the other one asks; refused; the codes differ; no answer; the clocks differ; too old; what should work; the other one has to allow it too; try it; it worked; it does not work |
| All devices | one to five on the map; the pointer is on another one; no place yet; moving, two change places, undo; nobody here; many (what is not here and has no place is a number that opens a list with the last day) |
| One device | everyday; nothing on; a switch works; allowed on one side only; pointer over there; kept by Scroll Lock; driven by the other one; after the emergency keys; paused; two with one name |
| Permissions | the desktop asks (portal); it was refused; accessibility on a Mac; local network on a Mac; not possible on this desktop; locked by the administrator; the policy cannot be read |
| Something is wrong | not here; what can I do; lost while the pointer was there; no network here; the other one forgot this computer; a change could not be saved; the daemon does not run |
| This computer | name, folder, look, start at login, icon; one device: name and colour; forget, with 6 s to take it back; keys and help with the address of this computer |

- **Taking back.** Moving is undone with the old map. "Forget" is sent only after 6 s, or when the window closes; until
  then "Undo" costs nothing.
- **Dragging on the map** swaps two computers if the place is taken. The same without a mouse: a device has "It stands:
  left, right, above, below, nowhere" in its row "Mouse and keyboard".
- **"Try it"** ends by itself when `kvm` says `driving`.
- **The code** is shown in large signs through both halves and is never cut or wrapped.
- **Why there is no answer** is said only as far as we know it. "No yes from the MacBook" covers a refusal and a
  time-out.

### By keyboard and screen reader

Everything can be reached with Tab in the order of reading; Escape goes back; the focus is visible on every surface.
Each device on the map is one button that is read as "MacBook, right, connected". A change of state is announced
once. If the system asks for less motion, nothing moves.

## 06c: files, clipboard, messages

- **Send files** opens the system's file chooser: on Linux `org.freedesktop.portal.FileChooser` through the `zbus` that
  Slint already brings along (else a line that says that there is none, with the `deskweave send` command), on macOS
  `NSOpenPanel`. Dropping files on a device or on its side works on X11 and macOS through `unstable-winit-030`, in one
  small file, because that part of Slint can change. On Wayland the window does not offer it.
- **A transfer** is a list of its files. Each row fills while its file moves; name and size stay readable. When
  receiving, only the current name, the number and the total are known, and only these are shown. Below: the time left,
  and Stop, which stays the same button until the end. If a transfer belongs to another device than the open one, it is
  a row above the map that leads there. Nothing hides it.
- After a stop or a failure: what was not sent, and "Send the rest". The window remembers the paths for that as long as
  it is open.
- **What came in:** the last transfers with "Open" (the system opens the file; never a program or a script: only the
  folder is opened for files that can run) and "Show in folder". Links are opened only by a press and are shown in full.
- **Clipboard:** "Text" or "Image, 1280 by 720", from where and when; "Show" fetches the text and hides it after 20 s,
  or when the window loses the focus.
- **Phone:** its last message, reply in place, and "too late" keeps what was typed.

## 06d: icon, login, pop-up

- **Icon** (Linux, Cargo feature `icon`, uses `zbus`): `org.kde.StatusNotifierItem` and `com.canonical.dbusmenu` in the
  daemon, on the D-Bus connection of the pop-ups. No new crate, no thread. Drawn as two small computers; the filled one
  has the pointer; both empty = paused. The pixels are made in the program, for light and dark panels, at 22 and 44.
  Without a watcher on the bus nothing is registered, and the daemon hears when one appears. It is made again only when
  one of its six states changes, not for each percent of a transfer.
- **Menu:** how things are; bring the pointer back (while it is away); what runs, with Stop; "Turn off for now" or
  "Turn on again"; Open Deskweave; Quit. Quit says that this computer can then not be reached.
- **Open** starts `deskweave-ui` from the folder of the daemon, or marks `front` if it is open. The daemon reaps it.
- **Start at login:** on Linux `~/.config/autostart/deskweave.desktop`, with the quoting rules of
  `linux/autostart.js`; on macOS a LaunchAgent, loaded with `launchctl bootstrap`. The entry is read back: the switch
  shows what is really there. If macOS or the administrator refuses, the window says so and tries nothing else.
- **Somebody wants to connect:** a pop-up with "Look", which opens the window with the code. There is no "Yes" in the
  pop-up: a yes without having seen the code would be worth nothing. At most one pop-up at a time and one in 10 s, on
  top of the limits of `docs/architecture.md` 4.4, so that nobody in the network can fill the screen. On a Mac the
  request waits in the window.

## Lightness

| | Limit | Today, measured with a test window of this design on X11 |
|---|---|---|
| Size of `deskweave-ui` | 14 MiB | 10.3 MB without screen reader support |
| Memory (PSS) with the map open | 28 MiB | 12.7 MB |
| CPU at rest, 10 s | 20 ms | 0 ms |
| CPU while a transfer runs, 10 s | 200 ms | 100 ms at four steps a second |
| Processes after closing | none | |
| Daemon with 06a and 06d | the limits of today | under 60 KiB more is expected |

`scripts/budget.sh` measures the window under Xvfb in the same way, on Linux. On macOS only the size counts, because CI
has no way to measure the rest reliably. A limit is set to what is measured plus 15 % when 06b is ready, if that is
less than the table.

**CI.** One new job, `window`, on Linux and on the Intel Mac: format, clippy, tests, size. It runs when
`crates/deskweave-ui`, `crates/deskweave-core` or `Cargo.lock` changes (a new row in `ci_plan.py`). The other jobs build
`-p deskweave -p deskweave-core` and never Slint, so they stay as fast as they are.

## Tests

- **`state.rs`:** one test for each situation in the table, from the JSON that the daemon sends. The JSON comes from
  files that a test of the daemon writes and compares, so the two cannot drift apart.
- **Drawn** (`tests/drawn.rs`, the testing backend and the software renderer, no display): each situation in light and
  dark at 1400, 1060, 760, 600 and 380 wide. Checked: nothing leaves the window or its area; no text is cut that should
  not be; no two names touch; everything starts and ends on the margin; the two halves are equal; all screens have one
  size and stand on one line; contrast at least 4.5. The pictures become an artifact of the PR for the owner.
- **With names that hurt:** 32 wide letters, right-to-left text, control characters, an empty name, two equal names.
- **With a real daemon** (Xvfb): start without a daemon; connect two; allow, deny, move, undo, forget and take back;
  the daemon stops and comes back; a second start brings no second window; closing leaves no process.
- **06a:** a watcher gets each topic once per change and at most four lines a second under a transfer; one that does not
  read is closed and costs no memory; the fifth is refused; no line holds a name, a path or a text. `places` with an
  unknown device, a double one or a phone changes nothing. Pause closes every link, survives a restart, and nothing in
  the table of features passes. `show` never gives a marked text, and nothing after something else was copied.
- **06d:** against a fake watcher on a private bus: registers, hears a new one, six states, the menu does what it says.
  The entry for the login: paths with a space, a quote, `$`, `%` and a backslash start the program.
- **By hand**, in the issue for manual tests: GNOME, Plasma and sway; the Mac; a screen reader once.

### TwinDesk tests

| File | Status |
|---|---|
| `traymenu.js` | **ported** (06d): connected and not connected, the way home, what is not allowed is not in the menu. n/a: the Mac's menu bar (18), submenus for features that do not exist. |
| `linux-autostart.js` | **ported** (06d), all paths and the rewriting of an older entry. |
| `sidebar-model.js` | **ported** (06b): order of devices, no device twice, not connected; its kinds were done in 05d. n/a: "via" (15), transport. |
| `welcome.js` | **ported** (06b) as behaviour: the first start leads to connecting, a restart half-way goes on, never again after an update. n/a: order of scripts. |
| `atomicfile.js` | **ported** since 02 (`fsutil`); 06a adds the new fields. |
| `modules.js`, `lazy-features.js` | **ported** in 05c. n/a here: pages and scripts. |
| `intro.js` | n/a: despite its name it tests the mesh (15). |

## Files

- **06a:** `daemon.rs`, new `changes.rs`, `devices.rs`, `trust.rs`, `identity.rs`, `features.rs`, `clipboard/controller.rs`,
  `kvm/service.rs`, `files/mod.rs`, `notify/mod.rs` (one `mark` each), `bin/deskweave.rs`, `deskweave-core/src/ipc.rs`;
  `tests/watch.rs`, `tests/settings.rs`. Documents: `docs/architecture.md` section 6, `docs/features.md`.
- **06b, 06c:** `crates/deskweave-ui/`, `Cargo.toml`, `ci.yml`, `ci_plan.py`, `budget.sh`, `deny.toml` if a licence of
  Slint's tree is missing there; `docs/architecture.md` section 3 (no longer "later"), a page for users in the wiki.
- **06d:** new `icon.rs`, `login.rs`, `notify/linux.rs` (shares its connection), `features.rs`: a row `icon` of the
  same kind as `mdns` (it belongs to no device, has a switch, a Cargo feature, and can be locked), on by default.

## Done when

- [ ] Two computers are connected and share the clipboard without anybody opening a terminal.
- [ ] Every situation of the table has its test and its picture, in light and dark, and the owner has seen them.
- [ ] The alignment test finds nothing at any of the five widths.
- [ ] The limits of the table hold in CI, and closing the window leaves no process.
- [ ] The daemon contains no Slint and has one thread; the minimal build does not grow by more than 10 KiB.
- [ ] Nothing in the window can do more than the CLI.

## Known limits

- GNOME without the extension shows no icon. The window then opens from the list of programs, and settings say so.
- On Wayland no files can be dropped on the window, and it cannot bring itself to the front.
- Before the `.app` (18) a Mac has no icon and no pop-ups, and Deskweave is started from its folder.
- The window shows at most five computers on the map, as one computer stands at each edge. More in a row comes with 15.

## Questions for the owner

1. **Does "Turn off for now" stay off after a restart of the computer?** Recommendation: yes. What somebody has turned
   off should not come back by itself; the icon and the window say that it is off.
2. **Is a Mac without an icon in its menu bar all right until the `.app` exists?** Recommendation: yes; the other way
   would be a second program that always runs.
3. **May the window start Deskweave by itself if it does not run?** Recommendation: yes, it is what everybody expects.

## Read, not tried

- That Slint's testing backend gives the places of all elements for a window drawn by the software renderer.
- That Plasma and the GNOME extension take an icon as pixels at 22 and 44, and a menu without submenus.
- That Slint's screen reader support works on both systems with this renderer, and what it adds to the size.
- That a window with this design starts and draws on the Intel Mac: only Linux was measured.
