# 06: The window, the icon in the panel, starting at login

Revision 3, after gate 0. Builds on 05c and 05d. The design was chosen by the owner after several rounds of sketches.
The sketches are not in this repository; this page has their rules and numbers. What was only read and not tried is
marked at the end.

> **Built**, all four parts. The pages for connecting two computers are those of [23](23-connect.md) now: what stands here about
> them is their first version. What the map, the pop-ups and the app say has grown with [21](21-the-app-tells.md).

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
| The icon in the menu bar of a Mac | It has to live on the main thread of a program with an AppKit loop, and macOS shows it reliably only for an `.app`. It came after the `.app`, in 0.2.1: [18b](18b-mac-icon.md). |
| Slint's own tray icon (`system-tray`) | The icon must be there while the window is closed, so it belongs to the daemon, and Slint is never linked there. |
| Pages for features that do not exist yet | The window draws rows from the table of the daemon, so a later feature adds a row and, if it runs, one line on top. |
| Support for screen readers | The owner does not want it now. It is one feature of Slint (`accessibility`, about 0.8 MB) and a name for each part, and can be added later. |
| Pop-ups for files that arrived or failed, and for a lost connection | They needed a design against too many pop-ups. They came later, with 21d and [18c](18c-comes-and-goes.md). |
| Other languages | Not planned now. All texts are in one file, so that it stays possible. |

## References

**TwinDesk** `1004343`: `shared/traymenu.js` (one menu, by kind; not connected: only connect, window, quit),
`linux/autostart.js` and `mac/login.js` (starting at login), `shared/ui-welcome.js` and
`docs/guide/getting-started.md` (first start), `linux/settings.js`, `shared/sidebar-model.js`. We take over behaviour,
not the look: TwinDesk has a page for each feature, we have one side for each device.

**Slint** 1.19.1: the software renderer draws paths with the feature `software-renderer-path`. It cannot draw shadows
or rotate. A text has a weight and no width.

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
   transfer (at most five steps a second, and never while something else moves).
5. **The window never guesses.** A switch shows "working" until the daemon has answered, and stands in the middle if
   only this side allows. A device that is not connected is "Disconnected": we do not know whether it sleeps.

## 06a: the daemon

### Hearing of changes

`{"id": 1, "cmd": "watch"}` is answered with `{"id": 1, "ok": true, "result": {"topics": [...]}}`. After that the
connection belongs to the watcher: it gets lines `{"changed": ["devices", "files"]}`, and what it sends is only read
to notice its end. Topics: `devices`, `files`, `clipboard`, `kvm`, `notifications`, `settings`, and `screen` in a build
that has it (11).

- One `tokio::sync::watch` channel with a counter for each topic, in `AppState`. A module calls `changes.mark(FILES)`
  where its state changes. With nobody listening that is one addition.
- Each watcher waits for the channel, writes the topics whose counter has moved, then sleeps 250 ms before it looks
  again. So a transfer costs at most four lines a second, however fast it is. This is the exception that
  `docs/architecture.md` section 5 asks a plan to name: the timer runs only after a change and only for a watcher.
- The first line comes at once and names all topics, so that a program that starts has one way to load.
- `IDLE_TIMEOUT` (30 s) does not count for a watcher. At most 4 watchers: the fifth gets `bad_state`. While a write
  waits for a slow watcher, its changes are only counters, so nothing grows.
- A watcher may say `"window": true`. There is one such watcher at a time; a second is answered with `window_open`,
  before the limit of 4 is looked at, and the first gets the line `{"front": true}`. This is how a second start of the
  window brings the first one to the front.
- **What ends by time says so too.** Two things change without an event today: a pairing request that ran out, and a
  received batch whose next file never came. Each gets a one-shot mark at its end, no repeating timer.

**Commands do not use this connection.** The window opens a short connection for each command, as the CLI does. So the
30 s limit stays right for them, and Stop never waits behind an `allow` that takes a second.

### New in what exists

| What | How |
|---|---|
| Place of all computers at once | `kvm` takes `"places": {"left": "<id>", "right": "<id>"}`: the whole map, checked as a whole (each device paired and at one edge only), saved once. Moving, changing two places and undo are the same command. `kvm place` stays. |
| Name and colour of a device | `{"cmd": "device", "args": {"id": …, "label": "Studio", "colour": "plum"}}`. Saved in its trust file as `label` and `colour`. `label`: 1 to 32 characters, cleaned as names from the network are; empty takes it away. `colour`: one of six words, anything else is an error; it counts only for a device that tells none itself. `devices` has both (`colour`: the told one first, and then `"ownColour": true`), and the CLI shows the label in place of the name and accepts it as `<device>`. |
| When it was last here | `lastSeen` (seconds) in the trust file. Kept in memory when a link ends, so that a device that leaves never waits for the disk, and written when the daemon stops, or with the next change of that device. A crash loses only this time. `devices` has it, and `pairedAt`. |
| What only one side allows | `devices` gets, for a connected device, `"theyAllow": ["files-send", …]`: IDs of **our** table (`files-send`, `files-receive`, not the words of the CLI). An ID is in it if at least one of its packet types is in the matching list of the other side: what we send in its incoming list, what we receive in its outgoing one. For this the link keeps the outgoing list of the other side too, which it drops today. |
| Connecting | `connect` answers when it knows the result, after 5 s at the latest: connected, or a `why` from the list below. An attempt that takes longer is given up, so that the next one does not open a second link beside it. `connect` and `pause` join the slow commands of the CLI, which else gives up after 5 s itself. `devices` has `expiresIn` for a pairing request. The window always sends the code that it showed with `accept`, so that a second request in the same moment is not accepted by mistake. |
| What was copied last | `clipboard` status gets `"last": {"kind": "text" / "image" / "hidden" / "other" / "none", "device": "<id>" or null, "at": …, "width", "height"}`. Never the text. |
| Showing it | `{"cmd": "clipboard", "args": {"show": true}}`: at most 500 characters of the text that came from a device, while it is still the last thing copied. |
| How the mouse is | `kvm` status gets `"locked": true` (Scroll Lock) and `"lastEnd": {"why": "lost" / "emergency" / "password_field" / why dragged files stayed here (07c) / what sent it home on Windows (19h3), "device", "at"}`. |
| Pause | `{"cmd": "pause", "args": {"on": true}}`, in the CLI `deskweave pause on` and `off`. See below. |
| This computer | `settings` answers and takes `name`, `colour` (counts at once), `look` (`system`, `light`, `dark`), `folder`, and from 06d on `startAtLogin` and `icon`. Where there is no icon to turn on (on a Mac, in a build without it, or when the administrator forbids it), the answer leaves `icon` out. While the icon is on, the answer on Linux has `iconShown`: `false` if this desktop has no panel that shows icons, or no session bus. On a Mac `iconBroken`: `true` comes with it if the program of the icon broke or is not there (plan 18b). A change of it is told as `settings`. `arrivals` is the switch of plan 18c, there under the same conditions as `icon`, and not on a Mac. A new `name` is saved and counts from the next start of Deskweave; the answer has both names while they differ. |
| Messages | `notifications` takes `"peek": true`: the list without moving the mark "since your last list", and with a `version` for each message. `reply`, `action` and `dismiss` take this `version` and are refused if the message has changed since. The window always does it this way; the rule for the CLI stays. |

`IPC_VERSION` becomes 3, and 4 with `confirm`: an older daemon ignores that word and pairs without our yes, so the
window must not ask one to pair. The commands do not look at the version. An unknown topic or field is ignored by both sides.

A Mac asks for its permission when `be-controlled` is turned on (`AXIsProcessTrustedWithOptions`). For this
`core-foundation` `=0.10.1` becomes a direct dependency, only on macOS and with the feature `kvm`; it is in the tree
already through `core-graphics`.

**What was copied last** is a record of its own, `current {kind, device, at}`, set for every change of the clipboard
before any filter: also for a marked text, a text that is too large, something that is neither text nor image, and an
empty clipboard. The backends drop these today, so `Change` gets them as kinds of their own. Two rules:
- The same unmarked text or image as `current` already names leaves it as it is. Wayland reports our own selection
  back to us, and clipboard managers do the same on X11; else each text from a device would count as copied here.
- `current` is `none` as soon as the backend stops looking. A Mac looks only while a device with the clipboard is
  connected, and what was copied after that is not known.

`Sync.last` cannot serve for this: it keeps the old text when one of these is copied. `show` gives `Sync.last` only if
`current` is an unmarked text from a device. The clipboard backend is not asked again: on Wayland an offer can be read
only once.

**Pause** is a state, not a trick in `allows`:
- The gate closes first, under the same lock as `allow`: `Features::allows` says no for everything while it is on, and
  `Features::state` says `paused` before it looks for `needs`.
- One function `set_paused` does for all paired devices what `deny` does for one: end transfers, let the pointer come
  home, close the links and let them start again with only ping and the colour.
- Turning off always happens, also if it cannot be saved (with a warning). Turning on again happens only after saving.
- It stays off after a restart. `status`, `settings` and `devices` have `"paused": true`.
- `allow` during a pause is saved and answered with `paused`; it works after the pause. Choices and places stay.

**Why.** The window has words of its own, and may not compare English sentences. Every refusal or problem that it
shows gets an optional string `why` beside the text. `error.code` stays as it is: it is a closed list, and a new word
there would make the whole answer unreadable for an older CLI. The words: `no_answer`, `clock`, `bad_address`,
`no_network`, `portal_asks`, `portal_refused`, `no_permission`, `password_field`, `no_keyboard`, `not_possible`, `policy_locked`, `policy_unreadable`,
`paused`, `disk_full`, `folder_missing`, `cannot_write`, `is_folder`, `folder_too_big`, `cannot_read`, `left_out`, `incomplete`, `peer_refused`, `not_taken`, `broken_off`,
`timeout`, `image_failed`, `not_saved`, `window_open`, `bad_name`, `bad_place`, `too_many`, `drag_keys`, `drag_cross_key`,
`drag_no_file`, `drag_no_end`, `drag_slow`, `drag_needs_control`, `drag_off`, and of the command `screen`: `not_allowed`, `not_connected`,
`not_there`, `busy`, `over`, `too_early`, `asks_again`. Later plans added more: all stand with their sentences in `why`, `crates/deskweave-ui/src/words.rs`.
An unknown one is shown with the text of the daemon. A test
goes through all.

### Security of 06a

- The control socket is only for the same user, as before. **Showing copied text** gives a program of this user
  something that it could take from the clipboard on X11 and macOS, but not without the focus on Wayland. We accept
  it: the same program can already use every other command of the socket. The daemon holds the last text today, to
  compare it; nothing more is kept. The text is not in the status, the log or the lines of a watcher.
- A label comes from the user but is printed in commands and the log: it passes the cleaning and the rules for names
  in printed commands from 05d.
- The name of this computer goes to the network, as today. More than 32 characters or a forbidden one is refused, not
  replaced in silence.
- `pause` wins over everything, also over `allow` during a pause.
- **A stranger who said yes first.** The window asks with `"confirm": true`: their yes alone pairs nothing, and nothing
  is saved before the user has said yes here too (`protocol.md`, "Pairing packet"). "The codes differ" sends `reject`. Leaving the question, with Escape or by closing the window, counts as "differ".
  The choices appear only after "Yes, the same" on this side.

## 06b: the window

### Program

```
crates/deskweave-ui/
  Cargo.toml, build.rs
  src/main.rs        start, one window, the event loop, what a press does
  src/connecting.rs, src/sending.rs, src/dropping.rs, src/answering.rs, src/picture.rs
                     what a press does there, one file for each
  src/known.rs       what the daemon said, and over it what only the app knows
  src/answers.rs     answers of the daemon -> what is known
  src/daemon.rs      one connection that listens, a short one for each command
  src/state.rs       answers of the daemon -> what a view shows (no Slint, plain data)
  src/words.rs       every sentence
  ui/*.slint         parts.slint, map.slint, side.slint, walk.slint, app.slint, tokens.slint
  src/lib.rs         what main, the example and the tests share
  examples/look.rs   the window with made-up devices
  ui/font.ttf, ui/headings.ttf, ui/font-license.txt
```

- Dependencies at the start (today's stand in `crates/deskweave-ui/Cargo.toml`): `deskweave-core`;
  `serde_json` as in the workspace; `slint = "=1.19.1"` and `slint-build = "=1.19.1"`,
  `default-features = false`, features `std`, `compat-1-2`, `backend-winit-x11`, `backend-winit-wayland`,
  `renderer-software`, `software-renderer-path`; on Linux `zbus = "=5.19.3"`, `default-features = false`, `tokio`
  (only for its messages, see the next point); on macOS `objc2`,
  `objc2-foundation` and `objc2-app-kit` in the versions that `crates/deskweave` has, `=0.6.5` and `=0.3.2`, for
  `NSOpenPanel` and `NSWorkspace`. For tests `i-slint-backend-testing` with `renderer-software` and `i-slint-core`,
  both `=1.19.1`. No tokio.
- **Since 1 January 2027 the app has its own connection to the session bus** (`crates/deskweave-core/src/dbus_thread.rs`), and of `zbus` only the
  messages, as the service has. Our copy of Slint no longer asks the desktop either: `looks.rs` does, and tells it. So `async-io` and `blocking` are
  gone. `zbus` only builds with one of its two features, so the app names `tokio`, but nothing of it is in the program. `scripts/budget.sh` counts the
  wakeups at rest: at most 5 in 10 s.
- **The daemon must not change because of it.** In one build Cargo would join the features of `zbus`, and `deskweaved`
  would grow by 142 KiB. So `Cargo.toml` gets `default-members` without the window, `--workspace` disappears from
  `ci.yml`, `AGENTS.md` and `docs/review.md`, and `-p deskweave-ui` is always a command of its own.
- Threads: the main one with Slint's loop; one that reads the `watch` connection and asks for what changed; on Linux one that sleeps until
  the desktop says that its looks have changed; and one
  for each press, which sends its command and ends. So nothing waits behind a slow `allow`, `send` or `connect`.
- On start it connects. If no daemon runs, it starts `deskweaved` from its own folder (never one that it finds
  elsewhere) in a session of its own and without its input and output, so that it lives on after the window. It waits
  up to 5 s for the socket, and else says so, with a button to try again.
- Only one window, see `"window": true` above. Wayland does not let a program raise itself; there the window asks for
  attention, and that is all.
- `state.rs` is where the thinking is: `fn view(answers: &Answers, open: Open) -> View`. It is plain Rust, so nearly
  every situation is tested without a window.
- Text from devices is never interpreted: no Markdown, no links, one line, cut with an ellipsis. Slint `Text`, not
  `StyledText`.
- With `deskweave` and `deskweaved` it lies in one folder. Its version is compared with that of the daemon (`status`):
  if they differ, a line on top says that Deskweave has to be started again.

### Look

**One grid.** `--m` = 28 (window wider than 860), 22 (over 740), 18 (else). Every title, heading, text, field, list
and button starts on the left margin of its area and ends on its right margin. No own indents. A test measures it.

| Part | Rule |
|---|---|
| Window | 1060 by 672 at first, with KDE's bar both together, and at least 380 by 480. The size is not remembered. |
| Header | 56 high. Left the title, right the buttons 32 by 32, the last one with its drawn edge on the margin. |
| Map | A neutral surface. Up to five screens: left, this one, right, above, below. **All in one size**, 16:10, so that edges and names form lines. What is there stands in the middle, also two computers; while one is held, the map makes room for all five places. Below each its name in the middle, with a dot: filled = connected, ring = not here, accent = needs you. A few words below the name say what is not as the dot promises (21a). The name of the open device stands on a filled ground, that below the pointer on a weaker one, also in the row of phones. A ring stands only where files would go, or where the keyboard is. The page of who gets the files has a frame meanwhile, as in a narrow window it covers the map. The screen of one that is not here is dark, with a crossed-out Wi-Fi sign, and "Disconnected" stands below it; not if everything is turned off. Why the pointer came back is said as it was ("An app blocked it"), because it may be over. |
| Shelf | Under a line at the bottom of the map: phones and computers without a place. |
| Side | 380 wide (340 under 860), in the colour of the open device, grey if it is not here. |
| Up to 740 | One thing at a time: the map, or the side over the whole window, with "All devices" to go back. |
| Connecting | Two equal halves. In both the picture ends, the heading starts and the buttons stand at the same height. |

**One ribbon** of five bands runs through all screens, on a ground that gets darker. It is one world, in which this
computer is 265 by 163, and each screen shows the piece at its own place: so the ribbon leaves one screen and goes on in the
next, across the real gap between them. It runs sideways through this computer and those beside it, and upright through those
above and below. This computer has the upright one only if somebody stands there; with both, that one passes under. A phone
has a picture of its own. While connecting, the sideways ribbon runs through both halves, always seen in its whole height.
A half that is not found yet is grey and gets its colour when it is found.

Slint fits a path into the size minus the stroke, which gives each curve another scale. So, with `s` = width of the
screen / width of its piece and `w` = the stroke of the curve, each `Path` has `x` and `y` = `-w*s/2`, width and
height = those of the screen + `w*s`, and `stroke-width` = `w*s`, inside a rectangle that clips. The piece has the
proportions of the screen. Tried: 0.3 % away from the same drawing in SVG, against 9.4 % without the rule.

**Colours.** Colour stands for a device, never for a mood, and a computer has the same one in every app (issue #121):

- **Each computer has one colour of its own**, one of the six, and keeps it in its settings (`colour`, with `picked`).
  Until somebody picks one or it gives way, it follows from the device ID: the sum of its characters, modulo 6.
- **It is told to paired computers** in a packet of its own, `deskweave.colour` (`docs/protocol.md`), and not in the identity: that one
  is read only when a link starts, so a change would have to end the link, and a file on its way or the pointer over there with it. Each
  side tells it when a link starts, after pairing, when it changes, and when the other one said something new. The trust
  file keeps what was told, so the colour stays while the other computer is away.
- **Two that are paired and have the same one:** a picked colour beats one that nobody picked, else the smaller device ID
  keeps it. The other takes the first that neither itself nor a paired device has, and that one counts as not picked. If none is
  free, it stays: more than six computers may share. Only the weaker one ever moves, and never to a colour that a stronger one is known
  to have. So the strongest is at rest from the start, then the next, and so on: it always ends.
  With more than six computers, two that share a colour look again only at the next new colour or start, also if one is free by then.
- **Picked at the same moment:** if a stronger computer picked the same one a moment earlier, the press ends in the first free colour.
- **It is picked only on the computer itself**, in its settings. What paired devices have is crossed out there. The page of
  another computer says where its colour is changed.
- **A phone, KDE Connect and an older Weave tell none.** They get the first free of `coral`, `leaf`, `sand`, `sky`, `plum`, `slate` in the
  order of pairing, only in this app. The user can pick another, and what was picked before stays. What is picked or was saved
  counts for this computer, too: it never takes that colour, and gives it up if nobody picked it. A colour that the user picked for
  this computer stays, even if a phone has the same. All of it counts only as long as the device tells none itself. If a computer goes back to an
  older Weave, what it told is forgotten at the next link.
- **"This computer"** stands below the name of the one in the middle: words say it, not a colour. While the pointer is on another
  computer and no page is open, the words there are how to come back. While another computer controls this one, they say which (21a).
- **No switch and no policy:** the colour is a part of what a computer is, like its name. It runs nothing.
- **A limit, because each new colour is written to the disk, told to the app, and may change ours:** at most 30 of one device in 60 s
  count. So a paired device that sends without end, or always takes ours, is heard 30 times in a minute, and changes ours no more often.
  Whoever picks by hand stays below it. If the last one of an honest computer was over the limit, this app shows an older colour until that
  computer tells one again after that minute: with its next change, or at the next link. A link within the same minute does not put it right.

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
`#e5e4e0` `#37393d`. On a coloured side everything is made of its text colour: cards 7 %, buttons 13 %, lines 20 %;
the main button is filled with it. No text stands on 20 %, also not on a pressed button, and second text on a coloured
side is not paler than the first. Every text has a contrast of at least 4.5, measured in a test.

**Type.** Mona Sans (OFL), cut to what the window uses and with a name of its own, in the program: 13 small, 14 text,
28 name of the open device (weight 750; 25 if longer than 34 characters, 23 up to 740). Corners: 9 for what can be
pressed, 12 for groups and the window.

**What can be pressed looks like it.** A button has a surface. No underlined words in place of buttons, no icon
without a hint on hover.

### The buttons of the app itself

The app draws the line at its top alone. `Frame.shape` in `ui/tokens.slint` says how high the line is and which buttons stand in it, and the
Rust code sets it before the app is shown (`src/frame.rs`). Without that there is only the one for closing.

| Where | Buttons | Line |
|---|---|---|
| Windows 10 | minimize, maximize, close, in the corner, 46 wide. Closing turns red | 48 |
| Windows 11 | the same three, but Windows draws them, 30 high | 48 |
| X11 without GNOME, and Wayland desktops that are not named here | the same three, round and as large as the others | 56 |
| niri | maximize, close | 56 |
| sway, i3, Hyprland | close | 56 |
| macOS | its own three round ones, at the left end. In full screen they are gone | 52 |
| GNOME | those of GNOME's own setting, at the side where it has them. Without a setting only close, at the right. Each on a round ground of 24 | 46 |
| KDE on Wayland | none of ours: KDE's own bar stands above our line. In full screen, and where KDE has no bar, close | 40, with close 56 |

- On Windows 11 the frame of Windows reaches below the picture of the app at the top, and a small black window of ours in the corner keeps the
  picture away from its buttons (`src/windows_bar.rs`). So the menu for placing an app opens over "maximize". The ground of the buttons follows
  the page, the look and a question. If Windows refuses a part of that, the three of Windows 10 are there. Buttons as high as the line need the
  Windows App SDK, and we do not have it.
- On a Mac the app has the frame of macOS, with a see-through title bar over our picture (`src/mac_bar.rs`). macOS puts its buttons back at each new
  size, and tells us of it at once: then they go to the middle of our line again, before anybody sees it. "Your desk" and "Back" begin right of them,
  and at the left edge in full screen. A double click on the line does what the System Settings say: zoom, minimize or nothing. In full screen it does
  nothing. An empty toolbar would also give them this place, but on macOS 15 it swallows the clicks on our line. While another program is in front
  they are grey, in the look that was chosen in the app. On macOS 26 they are in the dark one where a dark page lies under them: connecting, and
  slate in a narrow app. macOS 15 draws them in a grey that can be seen there anyway, better than that of its dark look.
- On GNOME the settings portal says `button-layout` and `action-double-click-titlebar` (`src/looks.rs`), at the start and at each change, also while
  the app is open. What is left of the colon stands at the left. Words that we do not know count for nothing, and closing is always there, at the
  right if the setting does not name it. If nobody answers, it is only closing. The app follows at most five times a second, and buttons wait half a
  second after they have changed places. The portal says the same on some other desktops, but there it is not used. "Your desk" and "Back" begin right
  of buttons at the left.
- On KDE with Wayland the app asks KDE for its bar (`xdg-decoration`). KDE answers before the first picture, and again when that changes, and we look
  at each picture (`frame::of_kde`). So the app has its own button for closing again when KDE's bars are switched off. In full screen the app has it
  too, without asking KDE for anything new, or the bar would not come back after that. Two things KDE does not tell: that a rule takes the bar away
  from this one app, and that it leaves the bar out while an app is maximized. Then a double click on our line, Alt+F4 or Ctrl+Q helps.
- A double click on the free part of the line maximizes, or leads back, where the desktop can do that. On GNOME it does what its setting says:
  maximize, minimize, or nothing. What else can be set there, such as a menu, does nothing. Both clicks have to meet the line: one for a button
  that has gone since does not count.
- The buttons work while a question waits, but only with the mouse: the Tab key stays in the question.
- They rest for half a second after the page has turned, as all buttons do: a double click on close must not answer the question that it brings up.
  When only the buttons of the page became others, they go on.
- Closing from outside, as with Alt+F4 or the button of Windows 11 or a Mac, waits only where a question has just come.
- The buttons of a page and of a question also wait half a second after the app has changed its size, has come to the front, or, on Windows, a
  Mac and with X11, is to be seen again after it was minimized or covered. Wayland does not say that: there they wait when it gets the keyboard while a question is open or it asks
  what two computers will share.
- With X11 the app draws itself again when it gets the keyboard or the pointer. While it is minimized Slint gives up what is due, and some
  desktops, such as GNOME, do not ask for a new picture when it is back.
- They stand there once for all pages, and the Tab key reaches them last. Over a question they stand once more, in the same place.
- **Wayland lets no program end its own minimizing.** When the app is started again, it takes its window away and shows a new one of the same size, but
  only if nobody has looked at the app since our button was pressed.

### One device

From top to bottom, always in this order:

1. The name, and one sentence that says how things are.
2. What **runs**, each in a filled line with its own Stop. (In 06: transfers. Later: screens, sound, calls.)
3. A problem, if there is one: what it is, and the one button that solves it. At most one; the order is in `state.rs`.
4. "Send files" and "Send a folder", if allowed. The second only if the device takes folders (07d).
5. The choices of `offers` (05d), each a row with an icon, a name, one line and a switch. The table of the daemon
   decides which rows there are; a word that this version of the window does not know is shown with the text of the
   daemon and a neutral icon. For a computer, the last row is where it stands (21a).
6. "Forget this device". Name and colour are behind the pen.

A switch calls `allow` or `deny`. The link then starts again, which takes one to two seconds (05c). For 3 s after its
own command the window goes on showing the device as connected, so that nothing flickers.

### Situations

All of these are drawn and have a test in `state.rs`. The words are in `words.rs`; the sentences below are the rules.

| Group | Situations |
|---|---|
| Connecting | looking; found; several found; nothing found after 20 s; type an address; no answer there; do both show this code; waiting for the other yes; the other one asks; refused; the codes differ; no answer; the clocks differ (only the side that was asked knows this); what should work; the other one has to allow it too; try it; it worked; it does not work |
| All devices | one to five on the map; the pointer is on another one; no place yet; moving, two change places, undo; nobody here; many (what is not here and has no place is a number that opens a list with the last day) |
| One device | everyday; nothing on; a switch works; allowed on one side only; pointer over there; kept by Scroll Lock; driven by the other one; after the emergency keys; paused; two with one name |
| Permissions | the desktop asks (portal); it was refused; accessibility on a Mac; local network on a Mac; not possible on this desktop; locked by the administrator; the policy cannot be read |
| Something is wrong | not here; what can I do; lost while the pointer was there; no network here; the other one forgot this computer; a change could not be saved; the daemon does not run |
| This computer | name, colour, folder, look, start at login, icon; one device: name, and the colour if it tells none itself; forget, with 6 s to take it back; keys and help with the address of this computer |

- **Taking back.** Moving is undone with the old map. "Forget" is sent only after 6 s, or when the window closes;
  until then "Undo" costs nothing.
- **Dragging on the map** swaps two computers if the place is taken. The same without a mouse: a device has the
  row "Stands": left, right, above, below, nowhere.
- **When Deskweave was forgotten over there**, the window says so if that device was open; no list of the past is
  kept.
- **The permission for the local network on a Mac** cannot be asked for by a program. It is a sentence under "Nothing
  found", not a state.
- **After a no to the desktop** nothing asks again by itself. "Ask again" sends `deny` and `allow`.
- **"Try it"** ends by itself when `kvm` says `driving`.
- **Files over the edge** (07c) are offered on the page "What should work between them?", only by a computer that can
  do it. They have a switch there, and "Turn on all three" does not turn it on. The page comes once for each device, so
  nothing has to remember a no. Who was connected before this has the switch on the page of the device.
- **The code** is shown in large signs through both halves and is never cut or wrapped.
- **Why there is no answer** is said only as far as we know it. "No yes from the MacBook" covers a refusal and a
  time-out.

### By keyboard

Everything can be reached with Tab in the order of reading; Escape goes back; the focus is visible on every surface.

## 06c: files, clipboard, messages

- **Send files** opens the system's file chooser: on Linux `org.freedesktop.portal.FileChooser` (else a line that says
  that there is none, with the `deskweave send` command), on macOS `NSOpenPanel`.
- **A transfer** that this window started is a list of its files. Each row fills while its file moves; name and size
  stay readable. For what comes in, and what the CLI or a file manager sends, only the current name, the number and
  the total are known, and only these are shown. Below: how many are not there yet and the time left ("3 files, 2 min left"), and Stop, which stays the same button until the
  end. If a transfer belongs to another device than the open one, it is a row above the map that leads there. Nothing
  hides it.
- **Files and folders can be dropped** on a device: 07d, part 2.
- After a failure, not after a stop: what was not sent, and "Send the rest", for transfers of this window as long as it is
  open.
- **What came in:** the last transfers with "Show in folder". "Open" exists only for regular files whose ending is in
  a short list: pictures, PDF, plain text, sound, video. Everything else can only be shown in its folder. Links are
  opened only by a press, are shown in full, and must begin with `http://` or `https://`. Opening goes through the
  portal `OpenURI` or `NSWorkspace`, never through a shell.
- **The folder** is checked when the window opens, when it was changed, and when a transfer ends, and not in every
  answer of `files`: that would use a thread for the disk four times a second.
- **Clipboard:** "Text" or "Picture", from where and when; "Show" fetches the text and hides it after 20 s, or when the
  window loses the focus.
  A picture is shown at once, small and in its own proportions, at most 165 high (#122). It is fetched when the page of its
  device is open, and is gone from the window when the page closes. A very narrow or tiny one stands in a field of 56 by
  40. If it cannot be shown, only the words stand there, without a size in pixels.
- **A folder** that came in has the sign of a folder and the word "Folder", a file the sign of a file (#120).
- **Phone:** its last message, reply in place, and "too late" keeps what was typed.
  A page of its own holds the message as it was read, with the field for the answer: a newer one changes
  nothing there until something is pressed. Only Return and "Send" send. With the switch off, or while
  Deskweave is paused, there is no message in the window, and an open page of one closes.
  The first line is ours ("Messages on Phone"), the buttons of the message are in quotes and apart from ours.
  What was typed never moves to another chat: if it is not surely the same one, the message counts as gone.

## 06d: icon, login, pop-up

- **Icon** (Linux): `org.kde.StatusNotifierItem` and `com.canonical.dbusmenu` in the daemon, on a D-Bus connection of
  its own: that of the messages exists only while they are allowed, and throws calls to us away. No new crate, no
  thread. Drawn as a W, at first as two small computers. Six states: nobody here; connected; the pointer is on the other one; the other
  one uses this computer; something moves; turned off. The pixels are made in the program (ARGB, network byte order),
  for light and dark panels, at 22 and 44. Without a panel that shows icons nothing is registered, and the daemon
  hears when one appears. It is drawn again only when the state changes, not for each percent of a transfer.
- **Its switches.** Row `icon` in the table, Cargo feature `icon = ["dep:zbus"]`, can be locked by an administrator.
  Besides mDNS it is the only one that is on from the start: without it a closed window would leave nothing to see.
  Today the code makes its exception for the name `mdns` in `features.rs`, `daemon.rs` and `devices.rs`; a second such
  row would be taken for an old switch, given to devices and saved as off. So a row gets a field `global`, and all
  three ask for that. Test: after a second start the icon is still on and no device has it as a right.
- **Menu:** how things are; bring the pointer back (while it is away); what runs, with Stop; "Turn off for now" or
  "Turn on again"; Open Deskweave; Quit. Quit says that this computer can then not be reached. In names, `_` is
  doubled, because it marks a shortcut there. The hint of the icon has no name in it, because some panels read markup.
- **Open** starts `deskweave-ui` from the folder of the daemon, or sends `front` to the one that is open. The daemon
  reaps it when SIGCHLD arrives.
- **Start at login** is a command and not a feature. It only writes or deletes one file, and the system reads it at
  the next login:
  - Linux: `~/.config/autostart/deskweave.desktop`, `Exec` with the path and no shell. A path with `%`, `$`, `"`,
    a backquote or a backslash is refused with a reason: where systemd starts the entry (Plasma, newer GNOME), no
    way to write them works. So is one in `/tmp`, `/var/tmp`, `/dev/shm` or `/run`: after a restart anybody could put
    another program there. `Hidden=true` and `X-GNOME-Autostart-enabled=false` count as off.
  - macOS: a LaunchAgent with `RunAtLoad` and without `KeepAlive`. No `launchctl`: it would start a second daemon at
    once, and turning off would end the running one. A copy that runs from a disk image or a place that macOS chose
    (`/Volumes/`, `AppTranslocation`) writes nothing and says why.
  - The switch shows what is there: it is on only if the file starts this copy. If the system or an administrator
    refuses, the window says so and tries nothing else.
- **Somebody wants to connect** (gone since plan 23, no pop-up asks this any more; part of `icon`, on its
  connection): "A computer that calls itself … wants to
  connect", with "Look", which opens the window with the code. There is no "Yes" in the pop-up: a yes without having
  seen the code would be worth nothing. At most one pop-up at a time and one in 10 s, on top of the limits of
  `docs/architecture.md` 4.4, so that nobody in the network can fill the screen. On a Mac the request waits in the
  window.

## Lightness

| | Limit | Today, measured with a test window of this design on X11 |
|---|---|---|
| Size of `deskweave-ui` | 8.7 MiB, on a Mac 5.25 MiB | 10.3 MB |
| Memory (PSS) with the map open | 15 MiB | 12.7 MB |
| The same on GitHub's Mac at twice the scale (footprint) | 17 MiB | 15.8 MiB; 24.3 before the memory of old frames was given back. A Retina display needs more: not measured yet |
| Time until it is drawn first | 700 ms, of which up to 500 ms are the desktop's answer about light or dark | 100 ms of CPU |
| CPU at rest, 10 s | 20 ms | 0 ms |
| CPU while a transfer runs, 10 s | 200 ms | 100 ms at four steps a second |
| Processes after closing | none | |
| Daemon with 06a and 06d | the limits of today | 127 KiB more: 45 for 06a, 82 for 06d. The first guess of 60 left out the code that reads and writes the messages of the icon, its menu and the pop-up. |

`scripts/budget.sh` measures the window under Xvfb in the same way, on Linux. The daemon is measured with a D-Bus
running, because the icon connects at every start; without a bus it says so once at most in the log. On macOS only the
size and the memory count, because CI has no way to measure the rest reliably. A limit is set to what is measured plus 15 % when 06b
is ready, if that is less than the table. The test window had the ribbon without the rule above, so 06b begins by
measuring it again.

**Corrected in 06b**, measured with the real drawing (`examples/look.rs`, release, X11): 13.3 MiB, 16.4 MB of memory
(17.6 MB at 1400 wide), 0 ms at rest. A transfer takes 150 ms in 9 s, at 1400 wide 180 ms, and up to 340 ms if the
machine builds something at the same time. So 200 ms would fail by chance.

**Smaller after the review:** 8.65 MiB in place of 13.3, measured on Linux. 3.0 MB were word lists for breaking
lines in Chinese, Japanese, Thai, Lao, Khmer and Burmese (`vendor/icu_segmenter_data/README.md`), 1.6 MB came from
`opt-level = 3`, and 0.25 MB from the fonts. So the window has a build profile of its own, `window`, and the daemon's is
unchanged. The price: a Thai, Lao, Khmer or Burmese name can break inside a word. Chinese and Japanese break as before.
The limits are now 9.5 MiB, for 10 % more with what 06c brings, and 20 MiB of memory.

**Files on their way (1 January 2027).** The screen where they arrive goes dark, and its picture comes back from the left. An
arrow is on both screens. To a phone, which is too small for that, this computer shows it. It begins after 0.3 seconds, so that nothing flashes
for a small file. The service says four times a second how far it is; the edge follows on whole pixels (`loads.rs`), and a step draws a strip of at most 16 px.
It is at most five a second: each one wakes the app three times on Linux (the timer, the answer of the desktop, and the pause
of Slint after a picture). Its timer runs only while there is a step to draw: not while the app is minimized,
or covered if the system says so, or while a page lies over the map. If the system wants no animations, the edge moves ten times in all.
What has arrived before stays there until the next files are shown.

**A transfer draws less.** Its progress and time left are by themselves (`Now`), because a change in a struct draws
everything again that reads any part of it. And the ribbon is a picture that is drawn once for each colour, place and
size: `lib.rs` works out each point from how far it is from the middle of the ribbon. A transfer takes 50 to 60 ms in 10 s on a busy machine, so its limit is
200 ms again. The time until it is drawn first is not measured, only the processor time of the start: 30 to 50 ms.

**Connected**, measured with the real window beside a daemon on Linux: 9.2 MiB, 14.4 MiB of memory, nothing at rest.
The limits stay.

**Lower since 0.2.1**, each about 10 % above what CI measures: 6.25 MiB for the size on a Mac (measured: 5,951,592 bytes) and 16 MiB of memory on
Linux (measured: 14,404 to 14,551 KiB). The size on Linux is 9,595,448 bytes, so its limit stays.

**Without what reads pictures for Slint.** Slint always brings what reads PNG, JPEG and SVG files, and the app never asks for it
(`vendor/i-slint-backend-winit/README.md`). That it needs none of it is shown by the build of the app alone: Slint then has no function that
reads a picture, so a use of one would not compile. The pictures of `tests/drawn.rs` cannot show that: the library for tests brings the readers
back. Measured in CI, and the limits are close above it, so that it stays so:

| | Before | After | Limit before | Limit now |
|---|---|---|---|---|
| The app on Linux | 9,958,192 bytes | 9,010,736 | 9,961,472 | 9,113,600 |
| On Windows | 6,275,072 | 5,347,840 | 6,291,456 | 5,427,200 |
| On a Mac | 6,289,232 | 5,418,352 | 6,553,600 | 5,505,024 |
| `.deb` | 4,622,148 | 4,392,128 | 5,500,000 | 4,500,000 |
| `.rpm` | 4,629,497 | 4,400,065 | 5,500,000 | 4,500,000 |
| Installer for Windows | 3,713,208 | 3,394,295 | 4,194,304 | 3,500,000 |
| Image for a Mac, one kind of processor | 4,205,683 | 3,863,481 | 4,560,000 | 4,020,000 |
| Image for both kinds of Mac (before: 0.3.1) | 8,369,824 | 7,926,320 | 9,120,000 | 8,040,000 |
| Memory on Linux (PSS), the mean of four each on one machine | 14,447 KiB | 14,074 | 16,384 | 15,360 |
| On Windows, own / all | 6,520 / 24,716 KiB | 6,704 / 24,596 | 7,680 / 27,648 | 7,424 / 26,624 |
| On a Mac (footprint) | 16,048 KiB | 15,828 | 18,432 | 17,408 |

The memory on Windows and on a Mac was measured once each, so a difference that small says nothing.

**Raised on 1 January 2027, only for the app on Linux:** from 9,113,600 to 9,138,176 bytes. Two features came at once: the line that Hyprland, sway
and niri need to start Weave at login, and files on the map that wait or did not all arrive. The app has 9,130,416 bytes with both, and the limit is
again close above it. The memory and the work at rest stay as they were, and so do their limits.

**Raised once more on 1 January 2027, for the app on Linux:** from 9,138,176 to 9,150,464 bytes. That who was left out can be brought back made it
9,136,304 bytes, and the note about a computer that ended the pair makes it 9,141,552. The limit is about 9 KB above that. The memory and the work at rest keep
their limits. On Windows it goes from 5,424,128 to 5,429,248 bytes, so the limit there goes from 5,427,200 to 5,437,440.

**The buttons of the app itself** made it larger, on 1 January 2027. The limits are again close above the sizes; with
Apple silicon there is room for one step of 16 KiB. The memory and the work at rest keep their limits:

| | Before | After | Limit before | Limit now |
|---|---|---|---|---|
| The app on Linux | 9,141,552 bytes | 9,172,272 | 9,150,464 | 9,179,136 |
| On Windows | 5,429,248 | 5,448,704 | 5,437,440 | 5,455,872 |
| On a Mac with Intel | 5,500,800 | 5,521,456 | 5,505,024 | 5,529,600 |
| On a Mac with Apple silicon | 5,012,512 | 5,029,200 | 5,029,888 | 5,046,272 |

**Raised on 1 January 2027, only for the app on Linux, because of zbus 5.19.3:** from 9,179,136 to 9,224,192 bytes. The app went from 9,173,296 to
9,217,840. What grew is the part of `zbus` with which a program offers objects to others. The app offers none, but the library always brings that part
along. The next step takes the connections of `zbus` out of the app, as the service did before, and then the limit goes down again. The memory and the
work at rest keep their limits.

**Lowered on 1 January 2027, for the app on Linux: from 9,224,192 to 8,585,216 bytes**, because the app has its own connection to the session bus. Of
`zbus` it keeps the messages. Both apps in turns on one machine, three rounds, with the portal of a desktop (`xdg-desktop-portal` with its part for GTK):

| | With the connection of `zbus` | With our own |
|---|---|---|
| Size | 9,217,840 bytes | 8,576,984 |
| Memory (PSS), with a portal / without a bus | 13,806 / 14,588 KiB | 12,888 / 13,749 |
| Its own part of that (RssAnon), with a portal | 3,141 KiB | 2,971 |
| Threads, with a portal / without a bus | 5 / 4 | 4 / 3 |
| Processor time to start | 20 to 30 ms | 20 to 30 |
| At rest for 10 s: processor time, wakeups | 0 ms, 0 | 0 ms, 0 |
| From the switch of the desktop to a dark or a light app, with the picture that shows it | 21 to 30 ms | 22 to 28 |
| A switch while the portal was away, when it is back | not seen | seen at once |

**Lowered on 2 January 2027, for the app on Linux: from 8,585,216 to 7,745,536 bytes.** It measures 7,698,368 in CI, 856,896 less than before:

- On Wayland winit brought a frame for desktops that draw none. The app has its own line and buttons, or the bar of KDE, so on GNOME that frame was
  made at each start and then hidden. For it winit started five small programs (`dbus-send` three times, `gsettings`, `fc-match`) and waited for them.
- Slint brought what opens addresses in a browser. The app opens none.
- Functions with the same code are there only once (`crates/deskweave-ui/build.rs`): 79 KB of it.

The second point counts on the others, too: on Windows the app has 5,265,408 bytes (limit 5,455,872 -> 5,286,400), on a Mac with Intel 5,227,408
(5,529,600 -> 5,261,312).

Both apps in turns on GNOME 46 with Wayland, in a container, 20 starts each, the middle of them:

| | Before | Now |
|---|---|---|
| Programs that the app starts at each start | 5 | 0 |
| From the start to its first picture | 71 ms | 38 |
| Processor time to start, with those programs | 68 ms | 40 |
| Memory (PSS) | 12,943 KiB | 12,138 |
| Its own part of that (RssAnon) | 1,736 KiB | 1,716 |

**A candidate for later: the tables for unwinding** (`.eh_frame` and its index), up to 0.7 MB of the app and 0.38 MB of the service on Linux. Our programs
end at a panic (`panic = "abort"`), so nothing unwinds. `-C force-unwind-tables=no` leaves them out, except those of the standard library. The catch: after a
crash nobody can see from where a function was called, and tests need the tables, so the switch may stand only where a release is built, not in `.cargo/config.toml`.

**With Apple silicon** the app needs about 30 MiB instead of 15 on Intel, and has limits of its own (`18b-mac-icon.md`, "Limits").

**Tried, not taken: `MallocSpaceEfficient=1` for the app** (30 December, macOS 26 with Apple silicon, eight rounds in turns with the app as it is). The
icon has this setting. The app would have 12 MiB less, but it needs more processor time, and that counts first:

| Middle of 8 rounds | As it is | With the setting | More or less (mean, 95 % range) |
|---|---|---|---|
| Own memory at rest | 28.8 MiB | 16.7 MiB | -12.1 MiB |
| Processor while its size changes for 12 s | 5869 ms | 6755 ms | +878 ms (+494 to +1317), more in all rounds |
| Processor for a picture with ribbons, on the pages of connecting | 25.1 ms | 27.2 ms | +1.5 ms (+0.6 to +2.3), more in 7 of 8 rounds |

The likely reason: each picture of the app was a new piece of memory of several MB then. With the setting macOS keeps no old ones, so it had to make each new one from nothing.
Since 1 January 2027 the app has up to three pictures that stay while something moves (`vendor/i-slint-backend-winit/README.md`). The setting was not measured again since.

**CI.** One new job, `app`, on Linux and on the Intel Mac: format, clippy, tests, size. It runs when
`crates/deskweave-ui`, `vendor`, `crates/deskweave-core`, `crates/deskweave/src` or `Cargo.lock` changes, because it
also tests the window with a real daemon. Its artifact is the folder to try: the window, the daemon and the CLI. `ci_plan.py` gets this row, and `crates/deskweave-ui/` runs no other job. The
other jobs never build Slint, so they stay as fast as they are.

## Tests

- **`state.rs`, `answers.rs`, `main.rs` and the files beside it (`connecting.rs`, `sending.rs` and so on):** one test for each situation in the table, from the JSON that the daemon
  sends, and what each press sends. The test with a real daemon below keeps the two from drifting apart.
- **Drawn** (`tests/drawn.rs`, the testing backend and the software renderer, no display): each situation in light and
  dark at 1400, 1060, 760, 600 and 380 wide. Checked: nothing leaves the window or its area; no text is cut that
  should not be; no two names touch; everything starts and ends on the margin; the two halves are equal; all screens
  have one size and stand on one line; contrast at least 4.5. The pictures become an artifact of the PR for the owner.
  Tried in gate 0, with three conditions: the platform is set by hand with the software renderer (the short start
  functions use made-up letter sizes); `build.rs` turns debug information on for tests, and each check first asserts
  that it found its parts, because without it every search finds nothing and passes; and all texts use one component
  that says whether it is cut.
- **With names that hurt:** 32 wide letters, right-to-left text, control characters, an empty name, two equal names.
- **With a real daemon** (Xvfb): start without a daemon; connect two; allow, deny, move, undo, forget and take back;
  the daemon stops and comes back; a second start brings no second window; closing leaves no process; the daemon that
  the window started lives on; Stop works while an `allow` waits. The daemon is built first and its path given in a
  variable.
- **06a:** a watcher gets each topic once per change and at most four lines a second under a transfer; one that does
  not read costs no memory; the fifth is refused; no line holds a name, a path or a text. `places` with an unknown
  device, a double one or a phone changes nothing. Pause closes every link, survives a restart, works on a full disk,
  and nothing in the table of features passes. `show` never gives a marked text, and nothing after a password, an
  image, a too large text or a file was copied. A window that asks all the time does not make the CLI answer a message
  that changed, and neither does the window itself.
- **06d:** against a fake watcher on a private bus: registers, hears a new one, six states, the menu does what it
  says. The entry for the login: a path with a space or an apostrophe starts the program, and one
  that not every desktop can start, or that anybody can fill after a restart, is refused.
- **By hand**, in the issue for manual tests: GNOME, Plasma and sway; the Mac.

### TwinDesk tests

| File | Status |
|---|---|
| `traymenu.js` | **ported** (06d): connected and not connected, the way home, what is not allowed is not in the menu. n/a: the Mac's menu bar (18); "Connect to" and switches for features, which are in the window. |
| `linux-autostart.js` | **ported** (06d), all paths, the entry that counts as off, and the rewriting of an older entry. |
| `mac-login.js` | **ported** (06d): the file starts this copy, else the switch is off; a copy that runs from a disk image writes nothing; `&` and `<` in the path. n/a: the older login item. |
| `kvm-map-ui.js` | **ported** (06b) as behaviour: dragging to an edge gives that edge. n/a: groups of displays, our map has one screen for each computer. |
| `connection-doctor.js` | **ported** (06b) for "What can I do?": what was not seen is not claimed, and opening it again shows the present. n/a: USB, Bluetooth, screens. |
| `sidebar-model.js` | **ported** (06b): order of devices, no device twice, not connected; its kinds were done in 05d. n/a: "via" (15), transport. |
| `welcome.js` | **ported** (06b) as behaviour: the first start leads to connecting, a restart half-way goes on, never again after an update. n/a: order of scripts. |
| `atomicfile.js` | **ported** since 02 (`fsutil`); 06a adds the new fields. |
| `modules.js`, `lazy-features.js` | **ported** in 05c. n/a here: pages and scripts. |
| `intro.js` | n/a: despite its name it tests the mesh (15). |

## Files

- **06a:** `daemon.rs`, new `changes.rs`, `devices.rs`, `link.rs` (outgoing list), `trust.rs`, `identity.rs`,
  `features.rs`, `pairing.rs`, `clipboard/` (`controller.rs`, `mod.rs`, `x11.rs`, `wayland.rs`, `macos.rs`),
  `kvm/service.rs`, `files/mod.rs`, `notify/mod.rs`, `bin/deskweave.rs`, `deskweave-core/src/ipc.rs`;
  `tests/watch.rs`. Documents: `docs/architecture.md` sections 5 (the 250 ms) and 6,
  `docs/features.md`.
- **06b, 06c:** `crates/deskweave-ui/`, `Cargo.toml` (`default-members`), `ci.yml`, `ci_plan.py`, `budget.sh`,
  `deny.toml` if a licence of Slint's tree is missing there; `AGENTS.md` and `docs/review.md` (commands without
  `--workspace`); `docs/architecture.md` sections 3 (no longer "later") and 9 (limits of the window); a page for users
  in the wiki.
- **06d:** new `icon.rs`, `login.rs`, `features.rs`, `daemon.rs`, `devices.rs`, `Cargo.toml`; the row for the switch
  in `settings`. `AGENTS.md`, `docs/architecture.md` sections 5 and 8 (the icon is on from the start; no `tray-icon`
  crate) and `docs/features.md`.

## Done when

- [ ] Two computers are connected and share the clipboard without anybody opening a terminal.
- [ ] Every situation of the table has its test and its picture, in light and dark, and the owner has seen them.
- [ ] The alignment test finds nothing at any of the five widths.
- [ ] The limits of the table hold in CI, and closing the window leaves no process.
- [ ] The daemon contains no Slint and has one thread; the minimal build does not grow by more
  than 40 KiB (first planned: 10. Measured with the first part of 06a: 22. Hearing of changes, names, last seen and the
  answer of `connect` belong to no feature, so every build has them).
- [ ] Nothing in the window can do more than the CLI.

## Known limits

- GNOME without the extension shows no icon. The window then opens from the list of programs, and settings say so.
- On Wayland it cannot bring itself to the front.
- A new name of this computer counts from the next start of Deskweave.
- When the other side changes its choice, the app shows "Disconnected" for one to two seconds.
- A text of another device is hidden after 20 s. The time in which this computer sleeps does not count.
- "Forget" waits 6 s for "Undo". If the window is killed in this time, the device is not forgotten.
- A Mac has no pop-ups.
- The window shows at most five computers on the map, as one computer stands at each edge. More in a row comes with
  15.

## Decided by the owner

1. "Turn off for now" stays off after a restart of the computer, until somebody turns it on again. Opening the window
   does not turn it on; the window and the icon say that it is off.
2. A Mac has no icon in its menu bar until the `.app` exists (18). It is there since 0.2.1.
3. If Deskweave does not run, opening the window starts it, without asking.

## Read, not tried

- That Plasma and the GNOME extension take an icon as pixels at 22 and 44, and a menu without submenus.
- That the licences of Slint's tree on macOS are all in `deny.toml`. For Linux they were compared by hand.
- That the font may be in the program with its licence file beside it (OFL 1.1).
