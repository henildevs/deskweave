# 08d: Small phone features

Revision 1, for gate 0. Nothing here is built or tried yet; what was only read is marked at the end.

## Goal

A few small things between a phone and a computer, each worth its cost. The phone runs the normal KDE
Connect app. Four PRs, each useful alone:

| PR | Content | Linux | Intel macOS | Needs |
|---|---|---|---|---|
| **08d1** | battery of the phone, one warning when it is low, make the phone ring, ping with a text | yes | yes, without pop-ups | 08b |
| **08d2** | the phone controls the players of this computer | yes | `not built in` | 08b |
| **08d3** | the phone starts commands that you wrote down here | yes | yes | nothing open |
| **08d4** | the phone as touchpad and presenter | yes | yes | nothing open |

The order is use against risk: the first two give the phone little or no control. 08d3 and 08d4 need no
D-Bus, so they can be built beside the others. PR titles start with `08d:`, the only form that
`scripts/progress.py` counts.

### Left out

| Candidate | Why |
|---|---|
| Alert when a device disconnects | A phone's link also ends when its Wi-Fi sleeps, is weak, or you leave the house, so the alert would mostly be noise. |
| Players on the phone, from here | A terminal command is slower than the phone's own lock screen; it fits the tray (06). |
| Being found (the computer rings) | A computer that is lost is asleep, and then no packet reaches it; it would also need code to play sound. |
| Warning at 100 %, and this computer's battery on the phone | Nobody has to act on the first; the second needs one more D-Bus service to watch. |
| Connectivity report | The phone shows its signal itself, and would send a packet at each change of the signal. |
| Lock, both ways | The Android app has no packet for it (searched its source for `kdeconnect.lock`). 08d3 can start the lock command on Linux. |
| Keep awake | `systemd-inhibit` and `caffeinate` do it, and staying awake can defeat a lock that a security rule asks for. |
| System volume | It needs a sound server client, a new dependency. 08d2 has the volume of each player, 08d3 can start `wpctl`. |
| Text and keyboard from the phone | Our input backends press keys, not characters, so letters would be wrong on many layouts. Sharing a text (07a) works today. |
| Laser dot, cover art, shuffle, repeat | A window above all others, file transfers and more code, while the main buttons work without them. |
| Wake-on-LAN | It is for computers, not phones, and rarely works over Wi-Fi. Not planned now. |

## References

**KDE Connect Android** 1.37.6, commit `bd357fe922c3a8578d7277369a4b682ed5e3280b`, under
`src/main/java/org/kde/kdeconnect/plugins/`. Line numbers are of this commit.

| What | Where |
|---|---|
| Battery, sent when the plugin loads and at each change; ring; ping | `battery/BatteryPlugin.kt` 69-95, 116; `findmyphone/FindMyPhonePlugin.kt` 113-130, 177-184, 238; `ping/PingPlugin.kt` 46-52, 86 |
| Media: what the phone reads, and asks | `mpris/MprisPlugin.kt` 139-200, 282-377, 489-501 |
| Commands: the list, the request; a link can start one | `runcommand/RunCommandPlugin.kt` 30, 104-140, 200-229; `RunCommandUrlActivity.kt` 28-53, `AndroidManifest.xml` 269-282 |
| Touchpad, `keyboardstate`; key codes; presenter | `mousepad/MousePadPlugin.kt` 24-27, 78-133, 199-200; `mousepad/KeyListenerView.kt` 117-152; `presenter/PresenterPlugin.kt` 54-103 |
| A plugin loads if one packet type matches; a type we do not list is not sent | `PluginFactory.kt` 53-69, `../Device.kt` 141-142, 550-553 |
| Media, commands, touchpad and presenter stay loaded on the phone while it is away | `keepAliveWhenUnreachable` in each plugin; `../Device.kt` 700-705 |

**KDE Connect desktop** @ `86f967a4252e9f40f349d3d8619e9981cf7595ea`, `plugins/`:
`mpriscontrol/mpriscontrolplugin.cpp`, `runcommand/runcommandplugin.cpp`, `mousepad/x11remoteinput.cpp`,
`mousepad/mousepadplugin.cpp`.

**TwinDesk** @ `1004343`: `shared/battery-alerts.js`, `shared/disconnect-alerts.js`, `shared/pcnow.js`,
`shared/mpris.js`, `shared/deck.js`, `shared/phone-remote.js`, `shared/devctl.js`, `shared/task-alerts.js`.
`linux/phone.js` in the roadmap is about TwinDesk's own Android app.

## What all four share

- **No new thread, no new crate, no polling.** Nothing runs while nothing happens. Timers exist only after
  an event: 500 ms in 08d2, 30 s in 08d4.
- Packets count only from paired devices (`devices.rs`, `handle_packet`). A field of the wrong type counts
  as missing.
- A feature that is off drops its packets unread. The phone still shows its buttons for it, because it
  learns the lists only when it connects (plan 05). `features.md` says so.
- Text from a peer goes through `notify/clean.rs` before it is shown or printed.
- Any paired device may use a feature that is on. Switches for each device are plan 15.
- Never logged: ping texts, what plays, command names, programs and keys, pointer moves, battery levels.
  Logs may hold the device ID, numbers and counts.

| Id | Cargo feature | Default | Needs | Incoming | Outgoing |
|---|---|---|---|---|---|
| `phone` | `phone = ["notifications"]` | off | | `kdeconnect.battery` | `kdeconnect.findmyphone.request` |
| `media-receive` | `phone` | off | | `kdeconnect.mpris.request` | `kdeconnect.mpris` |
| `commands` | `commands = ["tokio/process"]` | off | | `kdeconnect.runcommand.request` | `kdeconnect.runcommand` |
| `kvm-phone` | `kvm` | off | `kvm-receive` | `kdeconnect.mousepad.request` | `kdeconnect.mousepad.keyboardstate` |

- Switches in `config.json`: `phone.on`, `media.receive`, `commands.on`, `kvm.phone`.
- `phone` uses the pop-ups and the text cleaning of `notifications`, so it cannot be built without.
- `commands` has its own, so that a package can leave it out. All are in `full`; the minimal build stays.
- `media-receive` is `not built in` on macOS, as `kvm-send` is, and its types are not advertised there.

## 08d1: `phone`

| Packet | Fields | Use |
|---|---|---|
| `kdeconnect.battery`, in | `currentCharge` whole number, `isCharging` bool, `thresholdEvent` ignored | outside 0 to 100, or a field missing: the packet is ignored |
| `kdeconnect.findmyphone.request`, out | none | the phone rings |
| `kdeconnect.ping`, both ways | `message` string, optional | exists already in the core; new is the text and the pop-up |

- **Battery.** `deskweave devices` gets `battery 82%, charging`, and `--json` gets `"battery": {"charge":
  82, "charging": true}` or `null`.
  - Known only while the phone is connected; forgotten when the link ends.
  - After turning the feature on over an open link it is `not known yet`: there is no packet to ask, the
    phone sends it at the next change or connection.
  - **One warning for each discharge**, TwinDesk's rule: at 15 % or less and not charging. It is ready again
    at 20 % or more, or when charging starts. We do not use the phone's `thresholdEvent`: it comes once, and
    is lost if the phone is away at that moment.
  - Unlike TwinDesk, a reconnect does **not** start a new cycle. Phones can reconnect many times a day, and
    each time would warn again. Only unpairing, turning the feature off or a restart forgets it.
- **Ring.** `deskweave ring <device>`. It prints `asked My phone to ring. Touch it there to stop.` There is
  no answer packet and no packet to stop it. The app uses the alarm sound at full volume (177-184), so a
  silent phone rings too.
- **Ping.** `deskweave ping <device> [text]`, up to 200 characters. It also replaces TwinDesk's task alert:
  `make; deskweave ping "My phone" "make is done"`. The user page says that other users of this computer can
  see a command line while it runs. An incoming ping shows a pop-up, at most one for each device in 10 s;
  the others are only counted, as today. While `phone` is off, ping stays as it is: a count and a log line.
- **Pop-ups.** 08b's `say_where` becomes `say(title, line)`: its own short D-Bus connection for one pop-up,
  then closed. So the feature holds no connection. No session bus, or macOS: no pop-up, everything else
  works, and `features.md` says so.
- **Errors:** `feature 'phone' is off; turn it on with: deskweave feature on phone`; `"My phone" is not
  connected`; `"My phone" does not offer to ring`.
- **Cost:** two numbers and a flag for each phone. A phone sends one packet for each percent.

**Done when**
- [ ] The battery shows, warns once for each discharge, and not again after a reconnect.
- [ ] `ring` makes the emulator's app ring; `ping` with a text shows the text there.
- [ ] No D-Bus connection is open one second after a pop-up; on macOS nothing fails without them.

## 08d2: `media-receive` (Linux)

The phone shows what plays on this computer, in its app and in its media notification
(`MprisMediaSession.kt` 226-231, on by default there), and controls it.

**From the phone**, `kdeconnect.mpris.request`:

| Field | Use |
|---|---|
| `requestPlayerList` | we send the list |
| `player` | which one; unknown: we send the list again and do nothing else |
| `requestNowPlaying`, `requestVolume` | we send the state |
| `action` | only `Play`, `Pause`, `PlayPause`, `Stop`, `Next`, `Previous`. KDE Connect calls any method that the phone names (283-286); we do not |
| `setVolume` | 0 to 100, cut to that |
| `Seek` | microseconds, passed on as they are |
| `SetPosition` | milliseconds; as in KDE Connect (309-314), the difference to `Position` goes to `Seek` |
| `setLoopStatus`, `setShuffle`, `albumArtUrl` | ignored |

**To the phone**, `kdeconnect.mpris`: `{"playerList": [...], "supportAlbumArtPayload": false}`, and for one
player `player`, `title`, `artist`, `album`, `isPlaying`, `pos` and `length` in milliseconds (`length` -1:
unknown), `rate`, `volume` (-1: none, which hides the slider), `canPlay`, `canPause`, `canGoNext`,
`canGoPrevious`, `canSeek`.
- **Never `url` or `albumArtUrl`.** The first is the page you look at, and the phone would load the second
  from the internet by itself.
- After a connection we send the list **and** the state of each player. The phone keeps old players while it
  is away and asks only about new ones (349-357), so it would show an old title.
- When the feature is turned off we send an empty list, so that the phone's notification goes away.

**How it listens.** One task and one D-Bus connection, open only while the feature is on **and** a connected
paired device lists `kdeconnect.mpris` as incoming.
- The connection code of `notify/linux.rs` (socket, one stream, question with a time limit) moves to
  `src/bus.rs`, in a first commit without a change in behaviour.
- `ListNames` once. Then two rules: `NameOwnerChanged` with `arg0namespace='org.mpris.MediaPlayer2'`, and
  signals from the path `/org/mpris/MediaPlayer2` (`PropertiesChanged` of the player, `Seeked`).
- Any signal only marks its player. Then one `GetAll` reads everything and one packet goes out. The next one
  for the same player waits until 500 ms have passed, so a player that signals all the time costs at most
  two packets a second, and the last state is never lost.
- Nothing asks for the position while something plays: the phone counts on by itself from `pos` and `rate`
  (`MprisPlugin.kt` 129-135).
- Skipped: `playerctld`, which repeats the others, and names that start with
  `org.mpris.MediaPlayer2.kdeconnect.`, which are players on phones.
- The name on the phone is the player's `Identity`, or the end of its bus name. A second one with the same
  name gets ` [2]`, as in KDE Connect.
- **Limits:** 16 players; 100 characters for a name, 200 for each text; 8 requests wait, more are dropped; 3
  s for an answer of a player.
- **CLI:** `deskweave media` prints the players that phones see, and the reason if it does not work: `there
  is no session bus` or `nothing plays`. Turning on and off is `deskweave feature on media-receive`.
- **macOS:** players of other apps are only visible through a private framework (`MediaRemote`), or app by
  app with an Automation permission. We use neither.

**Done when**
- [ ] Title and buttons work from the phone; pausing here shows there within a second.
- [ ] With no phone connected there is no D-Bus connection; with a paused player nothing wakes the daemon.
- [ ] A made-up action never reaches a player.

## 08d3: `commands`

You write commands down on the computer. The phone shows their names and starts one with a tap.

```
deskweave commands                                 the list: number, name, program, last result
deskweave commands add <name> -- <program> [argument...]
deskweave commands remove <number>
```

`config.json`: `"commands": {"on": false, "list": [{"key": "<32 hex>", "name": "Lock the screen", "run":
["loginctl", "lock-session"]}]}`. The file is already private (`0600`).

**Packets**
- In, `kdeconnect.runcommand.request`: `requestCommandList: true`, or `key`. `setup` and `stop` are ignored.
- Out, `kdeconnect.runcommand`: `commandList`, a **string** that holds the JSON `{"<key>": {"name": "...",
  "command": ""}}`, and `canAddCommand: false`. Sent when a device is ready, when it asks, and after a
  change. When the feature is turned off: `{}`.
- `command` is always empty. The app wants the field (30) and would show the program line on its screen and
  save it (121-125), and it can hold a password.

**Rules**
- **Nothing from the network can add, change or choose a program.** Only a `key` that is in the list counts.
- **The key is random, 128 bits.** On the phone, any web page or other app may open
  `kdeconnect://runcommand/<device>/<key>`, and the app then starts it without a question
  (`RunCommandUrlActivity` is exported and browsable). Our device ID is public on the network, so a key made
  from the name could be guessed.
- No shell. The program and its arguments are started as written; who wants a shell writes `sh -c`.
- Home folder as working folder, no input, output thrown away, a process group of its own. It goes on when
  the daemon ends. The result is kept in memory for `deskweave commands`; nothing is sent back.
- Limits: 20 commands; name 60 characters; 32 arguments; a line of 4 KiB; a key over 64 bytes is dropped.
  For each device 5 starts at once, then one each second. 8 programs run at a time; more are refused.
- tokio's `process` feature waits for the end of a program without a thread. It adds no crate.
- **Errors:** `the name is already used`; `there is no command 7`; in the list `last: ended with code 1` or
  `last: could not start, "wpctl" was not found`.
- **macOS:** starting a program needs no permission. But macOS may count a program that Deskweave started as
  part of Deskweave, with its Accessibility permission. The user page says so. If the system or an
  administrator does not allow a program, the list shows that it failed, and nothing else is tried.
- The user page has four examples for Linux: lock, suspend, volume up, stay awake for an hour.

**Done when**
- [ ] A tap in the real app starts the program, and only one from the list.
- [ ] An unknown key, a flood and a name full of shell characters start nothing else.
- [ ] No process is left over (zombie), and the thread count stays at one after 100 starts.

## 08d4: `kvm-phone`

`kdeconnect.mousepad.request` goes to the KVM task, as `deskweave.kvm.*` does, and from there to the input
backend that `kvm-receive` already opened. So there is no new backend, permission or portal question.
Turning it on also turns on `kvm-receive`, and the command says so.

| Field | Use |
|---|---|
| `dx`, `dy` | moves the pointer; must be finite, cut to 4000 (TwinDesk's limit) |
| `scroll: true` with `dy` | one wheel click, up if `dy` is over 0, as in KDE Connect (138-145). `dx` is ignored |
| `singleclick`, `doubleclick`, `middleclick`, `rightclick` | press and release |
| `singlehold`, `singlerelease` | the left button stays down, for dragging |
| `specialKey` | only 4 to 9, 12, 14 and 25: arrows, Page Up, Page Down, Enter, Escape, F5 |
| `key`, or a packet with `ctrl`, `alt`, `shift` or `super` | dropped |

- **The phone cannot type.** Nine keys, no letters, no shortcuts. It is still a mouse, so it can do what a
  mouse can.
- We send `kdeconnect.mousepad.keyboardstate` with `{"state": false}` when a device is ready and when the
  feature is turned on. The app then says that the keyboard is not supported (`MousePadActivity.kt`
  250-264).
- The presenter's next, previous, full screen and Escape are special keys, so they work. Its zoom uses Ctrl
  and is dropped. `kdeconnect.presenter` is not in our lists, so the phone does not send the dot.
- **One hand at a time.** Packets are dropped while another computer drives this one, or this one drives
  another. Motion from the phone never starts a crossing to another computer.
- **A held button is let go** when the link ends, the phone sends any click, the feature or `kvm-receive` is
  turned off, or 30 s pass without a packet. KVM's 3 s are too short: the app keeps the button down while
  the finger is lifted (`MousePadActivity.kt` 301-308, 463-466).
- At most 250 packets a second for each device. Over that they are dropped, except a release.
- **Errors:** those of `kvm-receive`, which `deskweave kvm` shows already.

**Done when**
- [ ] Moving, clicking, scrolling, dragging and the presenter's buttons work from the real app.
- [ ] Pulling the network during a drag lets the button go.
- [ ] `kvm-receive` alone never lets a phone in.

## What a paired but malicious phone could do

| Feature | Worst case | What limits it |
|---|---|---|
| `phone` | a wrong battery level; a pop-up every 10 s with its text | the title always names the device; text cleaned |
| `media-receive` | pause or skip; **read what plays** here. Both also work on the phone's lock screen | off by default; six actions only; no page address |
| `commands` | start your listed commands at any time | off by default; list only from here; rate and number limited |
| `kvm-phone` | use this computer as a mouse, so nearly everything | off by default; own switch; no letters; the lock screen still asks for the password |

- For a lost phone: `deskweave unpair`. The user page says it. An administrator can lock each id off.
- Each command that turns one of the last three on prints, in one line, what it allows and to which paired
  devices.

## TwinDesk tests

| File in `shared/test/` | Result |
|---|---|
| `battery-alerts.js` | **ported**: off by default, low once, ready again at 20 % or when charging, invalid levels, two phones apart, unpaired ignored. **Changed**: a new session does not start a new cycle. n/a: full battery; the desktop's own window, which 08b tests |
| `disconnect-alerts.js` | n/a, left out |
| `task-alerts.js` | **ported**: only paired devices get it, label only; the direction mark was ported in 08a. n/a: wrapper, watch slots, local API, because a shell and `ping` do it |
| `devctl-mesh.test.js`, `devctl-looking.js` | n/a: ringing this computer, and the state of a computer, are left out |
| `pcnow.js` | **ported**: reading only while a phone is there, first state, only known actions, nothing after it left. Changed: a paired computer may control too |
| `mediatray.js` | n/a, it is the phone's player here; for 06 |
| `deck.js` | **ported**: "paths stay on this computer", the device cannot point a tile at its own path, no command lines from the device, an unknown id does nothing. n/a: layout, sliders, windows, OBS, saved sets |
| `phone-remote-pad.js`, `phonetype.js`, `trackpad-cue.js` | n/a: gamepad, typing on the phone from here, and TwinDesk's own Android page. **Ported** from `shared/phone-remote.js`, which has no other test: bounds of moves, and letting go when the phone leaves |
| `linux-remote-input-mods.js` | n/a, no modifier is ever pressed |
| `locksync.js`, `keepawake.js` | n/a, left out |

## Tests

No test reaches the real desktop: `dbus-daemon` and `DBUS_SESSION_BUS_ADDRESS` as in 08b, input only in Xvfb
or a headless compositor as in `tests/kvm.rs`.

**Unit:** every field missing, wrong, at and over its limit; the battery rule as a table; the action list;
the 500 ms rule and the start limit with a clock passed in; the key codes; the `commandList` string.

**Integration**, with a raw paired peer:
1. 08d1: battery in `devices`; one pop-up at 15 %, none after a reconnect; `ring` and `ping` send exactly
   their packets; a device without the type gets a plain error.
2. 08d2: a fake player on the test's bus: list, state, each action, volume, seek; it leaves and comes back;
   two with one name; a reconnect sends the state again; 1000 signals in a second give at most three packets
   and the last state; a player that never answers delays nothing else.
3. 08d3: a listed program really runs (it writes a file); failure and missing program are shown.
4. 08d4: moves, clicks, wheel and keys arrive in Xvfb; each way that lets a held button go.
5. All: off and on over an open link; locked by the policy; an unpaired device does nothing.

**Attacks:** `action` = `Quit`, `Raise`, `org.x.Y`; a key with `../` or of 1 MB; 1000 starts in a burst;
`add`-like fields in a request; `dx` = 1e308; hold and vanish; text with ESC and U+202E; a phone packet
while another computer drives. **Log check** with `DESKWEAVE_LOG=trace`: a marker in every text, name,
argument and key never appears.

**Interop with the real Android app** (`scripts/interop-android.sh`):
- 08d1: `adb shell dumpsys battery unplug` and `set level 12` show in `devices`; after `ring` and `ping` the
  phone's notifications or activities show them.
- 08d2: a small fake player on a private bus; `adb shell dumpsys media_session` holds its title. If that
  does not work in the emulator, by hand, and said under Deviations.
- 08d3: `adb shell am start` with the `kdeconnect://runcommand/` address starts a program that writes a
  file. That also proves why the keys are random.
- 08d4: only if the touchpad page can be opened by a tap, as "Send ping" is today: a swipe moves the pointer
  of an Xvfb.

**By hand, for the owner:** a warning on GNOME and Plasma; music in a browser; the presenter; a Mac with
08d4.

## Budgets

Existing limits stay. The sizes below are guesses; each PR reports the measured ones.

| PR | Program | Idle cost, new rows in `scripts/budget.sh` |
|---|---|---|
| 08d1 | under 30 KiB | switched on with a phone that is quiet: the limits of the idle daemon |
| 08d2 | under 80 KiB on Linux, 0 on macOS | on, no phone: as idle. On, phone and paused player: at most 512 KiB more `RssAnon`, CPU limit of the idle daemon, one thread |
| 08d3 | under 60 KiB | on, nothing running: as idle |
| 08d4 | under 20 KiB | none: it uses the row of `kvm-receive` |

If 08d2 goes over its memory row or adds a thread, stop and report under Questions.

## Files

New: `src/phone.rs` (d1), `src/bus.rs` and `src/media.rs` (d2), `src/commands.rs` (d3), `src/kvm/phone.rs`
(d4), and a file in `tests/` for each of the first three. Changed: `features.rs`, `devices.rs`, `packet.rs`,
`identity.rs`, `daemon.rs`, `lib.rs`, `bin/deskweave.rs`, `Cargo.toml`, `notify/linux.rs` and
`kvm/service.rs` (d1, d2), `kvm/mod.rs` and `tests/kvm.rs` (d4), the budget and interop scripts,
`docs/features.md`, `docs/protocol.md`; with d3 also `docs/architecture.md` section 5: only `commands` may
start a program.

## Questions for the owner

1. **Commands from the phone (08d3)?** Handy for lock, suspend and volume, but a stolen unlocked phone can
   start them. Recommendation: yes, off by default, and never more than the list.
2. **Touchpad without a keyboard (08d4)?** Recommendation: yes. It covers the sofa and the presenter;
   letters need a plan of their own for keyboard layouts.
3. **No alert when a phone disconnects?** Recommendation: leave it out. It can come later for about 100
   lines and one timer for each lost link.
4. **The phone's players from here: now in the terminal, or with the tray (06)?** Recommendation: with the
   tray.

## Read, not tried

- How often a phone really loses its link in a day.
- That 08b's short connection leaves its pop-up on screen on every desktop. GNOME's source keeps it if it
  cannot match the sender to an app; 08b already relies on it.
- The media notification in the emulator, and how often real browsers send `PropertiesChanged`.
- That motion from the phone can be kept from crossing on X11, where our barriers see injected motion too.
  If it takes more than a small change in `kvm/sending.rs`, stop and ask.
- That macOS counts a started program as part of Deskweave; and `loginctl lock-session` without a session
  number, from a daemon that the desktop started at login.
