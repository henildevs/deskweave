# 08d: Small phone features

Revision 3: the findings of gate 0 and of the second look are applied. Nothing here is built or tried yet; what was
only read is marked at the end. Fits 08b with the second round of its review fixes.

## Goal

A few small things between a phone and a computer, each worth its cost. The phone runs the normal KDE Connect app.
Four PRs, each useful alone:

| PR | Content | Linux | Intel macOS | Needs |
|---|---|---|---|---|
| **08d1** | battery of the phone, one warning when it is low, make the phone ring, ping with a text | yes | yes, without pop-ups | 08b |
| **08d2** | the phone controls the players of this computer | yes | `not built in` | 08b |
| **08d3** | the phone starts commands that you wrote down here | yes | yes | 08b |
| **08d4** | the phone as touchpad and presenter | yes | yes | nothing open |

The order is use against risk: the first two give the phone little or no control. 08d3 and 08d4 do not need them, so
they can be built beside them. The first of the four lets `scripts/progress.py` know the form `08d1`
(`\d\d(?:[a-z]\d?)?`, in `STEP` and in `roadmap`, with a line in its self-test) and names the four parts in the
roadmap. Until then no title may start with `08d:`, or 08d looks done.

### Left out

| Candidate | Why |
|---|---|
| Alert when a device disconnects | A phone's link also ends when its Wi-Fi sleeps, is weak, or you leave the house, so the alert would mostly be noise. |
| Players on the phone, from here | A terminal command is slower than the phone's own lock screen; it fits the tray (06). |
| Being found (the computer rings) | A computer that is lost is asleep, and then no packet reaches it. |
| Warning at 100 %, and this computer's battery on the phone | Nobody has to act on the first; the second needs one more D-Bus service to watch. |
| Connectivity report | The phone shows its signal itself, and would send a packet at each change of the signal. |
| Lock, both ways | The Android app has no such plugin (no folder for it under `plugins/`). 08d3 can start the lock command on Linux. |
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
| At a new link a plugin starts afresh: media asks for the players, commands for the list | `Plugin.kt` 97-108, 181-189; `mpris/MprisPlugin.kt` 241-257; `runcommand/RunCommandPlugin.kt` 94-96 |
| **But** a quick reconnect can reuse the old link; then no plugin is made again, and none asks | `../backends/lan/LanLinkProvider.kt` 409-427, `../backends/lan/LanLink.kt` 90-98 |

**KDE Connect desktop** @ `86f967a4252e9f40f349d3d8619e9981cf7595ea`, `plugins/`:
`mpriscontrol/mpriscontrolplugin.cpp`, `runcommand/runcommandplugin.cpp`, `mousepad/x11remoteinput.cpp`,
`mousepad/mousepadplugin.cpp`.

**TwinDesk** @ `1004343`, `shared/`: `battery-alerts.js`, `disconnect-alerts.js`, `pcnow.js`, `mpris.js`, `deck.js`,
`phone-remote.js`, `devctl.js`, `task-alerts.js`. (`linux/phone.js` is about TwinDesk's own Android app.)

## What all four share

- **No new thread, no new crate, no polling.** Nothing runs while nothing happens. Timers exist only after an event:
  500 ms and 3 s in 08d2, 20 ms and 30 s in 08d4.
- Packets count only from paired devices, and any of them may use a feature that is on (switches for each device are
  plan 15). A field of the wrong type counts as missing. Text goes through `notify/clean.rs` before it is shown.
- A feature that is off drops its packets unread. **Every phone will show the pages for touchpad, presenter,
  commands and media, although all are off**, because it learns the lists only when it connects (plan 05).
  `features.md` says so.
- Never logged: ping texts, what plays, command names, programs and keys, pointer moves, battery levels. Logs may
  hold the device ID, numbers and counts.

| Id | Cargo feature | Default | Needs | Incoming | Outgoing |
|---|---|---|---|---|---|
| `phone` | `phone = ["notifications"]` | off | | `kdeconnect.battery` | `kdeconnect.findmyphone.request` |
| `media-receive` | `phone` | off | | `kdeconnect.mpris.request` | `kdeconnect.mpris` |
| `commands` | `commands = ["tokio/process"]` | off | | `kdeconnect.runcommand.request` | `kdeconnect.runcommand` |
| `kvm-phone` | `kvm` | off | | `kdeconnect.mousepad.request` | `kdeconnect.mousepad.keyboardstate` |

- Switches in `config.json`: `phone.on`, `media.receive`, `commands.on`, `kvm.phone`.
- `phone` cannot be built without `notifications`, whose pop-ups and text cleaning it uses. `commands` can be left
  out alone. All are in `full`; the minimal build stays.
- `media-receive` is `not built in` on macOS, as `kvm-send` is, and its types are not advertised there.

## 08d1: `phone`

| Packet | Fields | Use |
|---|---|---|
| `kdeconnect.battery`, in | `currentCharge` whole number, `isCharging` bool, `thresholdEvent` ignored | outside 0 to 100, or a field missing: the packet is ignored |
| `kdeconnect.findmyphone.request`, out | none | the phone rings |
| `kdeconnect.ping`, both ways | `message` string, optional | exists already in the core; new is the text and the pop-up |

- **Battery.** `deskweave devices` gets `battery 82%, charging`, and `--json` gets `"battery": {"charge": 82,
  "charging": true}` or `null`.
  - Known only while the phone is connected. After turning the feature on over an open link it is `not known yet`:
    there is no packet to ask. The phone sends it at the next change, and usually at a connection.
  - **One warning for each discharge**, TwinDesk's rule: at 15 % or less and not charging. It is ready again at 20 %
    or more, or when charging starts. The phone's `thresholdEvent` is lost if it is away.
  - Unlike TwinDesk, a reconnect does **not** start a new cycle. Phones can reconnect many times a day. Only
    unpairing, turning the feature off or a restart forgets it; time alone never does. And whatever the phone
    reports, it gets at most one warning in 10 minutes. One that was held back comes with the first packet after
    them, if the battery is still low.
  - `features.md` says: a phone that was charged and emptied again while it was away gives no second warning.
- **Ring.** `deskweave ring <device>`. It prints `asked My phone to ring. Touch it there to stop.` There is no
  packet that answers or stops it. The app uses the alarm sound at full volume (177-184), so a silent phone rings
  too. **It needs two permissions on the phone**, and the user page says where: notifications (225-229), and
  full-screen notifications (manifest 62; on the phone under Special app access). Without the second, a phone with
  its screen off shows a message with at most the normal notification sound; the alarm starts only when it is tapped
  (125-127, 163-167).
- **Ping.** `deskweave ping <device> [text]`, up to 200 characters. It also replaces TwinDesk's task alert: `make;
  deskweave ping "My phone" "make is done"`. The user page says that other users of this computer can see a command
  line while it runs. A text that is empty after cleaning counts as no text, both ways. An incoming ping shows a
  pop-up, at most one for each device in 10 s; the others are only counted, as today. While `phone` is off, ping
  stays as it is: a count and a log line.
- **Pop-ups.** 08b's `say_where` becomes `say(title, line)`: its own short D-Bus connection for one pop-up, then
  closed. It goes through 08b's `show`, which asks the bus who the service is and sends only there. It also stops if
  receiving was turned off meanwhile; here the feature's own switch counts. 08b's limit (5, then one a second) is
  for notifications; here the two above count. No session bus, or macOS: no pop-up, everything else works, and
  `features.md` says so.
- **Errors:** `feature 'phone' is off; turn it on with: deskweave feature on phone`; `"My phone" is not connected`;
  `"My phone" does not offer to ring`.

**Done when**
- [ ] The battery shows, and warns once for each discharge; a reconnect does not repeat it.
- [ ] `ring` makes the emulator's app ring, also with its screen off; `ping` with a text shows it there.
- [ ] One second after a pop-up no D-Bus connection is open; macOS works without them.

## 08d2: `media-receive` (Linux)

The phone shows what plays on this computer, in its app and in its media notification (`MprisMediaSession.kt`
226-231, on by default there), and controls it.

**From the phone**, `kdeconnect.mpris.request`:

| Field | Use |
|---|---|
| `requestPlayerList` | always answered: the list, and then the state of every player |
| `player` | which one; unknown: we send the list again and do nothing else |
| `requestNowPlaying`, `requestVolume` | always answered with the state, also if nothing changed |
| `action` | only `Play`, `Pause`, `PlayPause`, `Stop`, `Next`, `Previous`. KDE Connect calls any method that the phone names (283-286); we do not |
| `setVolume` | 0 to 100, cut to that |
| `Seek` | microseconds, passed on as they are |
| `SetPosition` | milliseconds; as in KDE Connect (309-314), the difference to `Position` goes to `Seek` |
| `setLoopStatus`, `setShuffle`, `albumArtUrl` | ignored |

**To the phone**, `kdeconnect.mpris`: `{"playerList": [...], "supportAlbumArtPayload": false}`, and for one player
`player`, `title`, `artist`, `album`, `isPlaying`, `pos` and `length` in milliseconds (`length` -1: unknown),
`rate`, `volume` (-1: none, which hides the slider), `canPlay`, `canPause`, `canGoNext`, `canGoPrevious`, `canSeek`.
- **Never `url` or `albumArtUrl`**: the page you look at, and a picture that the phone loads from the internet.
- `title`, `artist` and `album` are always there, also empty: the phone keeps the old one for a missing field
  (293-295).
- **When a device is ready, or the feature is turned on, we send the list, then every state**: a phone that reused
  its link does not ask. Later the list goes out when players come or go, and a state when it changed.
- **A question is always answered**, from a new `GetAll`. Only a state that we send by ourselves is left out if it
  equals the last one that this phone got. `pos` counts there only after `Seeked`, because it always differs while
  something plays. What a phone got is forgotten when its link ends or is replaced, and when the player leaves.
- When the feature is turned off we send an empty list, so that the phone's notification goes away.

**How it listens.** One task and one D-Bus connection, open only while the feature is on **and** a connected paired
device lists `kdeconnect.mpris` as incoming.
- Socket, connect, send and next message move from `notify/linux.rs` to `src/bus.rs`, in a first commit without a
  change in behaviour. `call`, which waits for one answer, stays with the pop-ups.
- First two rules, so that no player is missed, then `ListNames` and `GetNameOwner` once. The rules:
  `NameOwnerChanged` with `arg0namespace='org.mpris.MediaPlayer2'`, which brings each new owner, and signals from
  the path `/org/mpris/MediaPlayer2` (`PropertiesChanged` of the player, `Seeked`). We send to the owner's unique
  name. A signal counts only from there and marks all players of that owner; an answer also from the bus.
- **Questions never wait for each other.** One loop reads everything. A table holds `serial -> (player, deadline)`,
  with at most one open question for each player (first its `Identity`, then its state) and one timer for the
  nearest deadline, 3 s. Later answers are dropped. Actions ask for none.
- A signal only marks its player; a question marks it too, with the device that asked. Then one `GetAll` reads
  everything, `Position` too, and at most one packet goes to each phone. The next `GetAll` for the same player waits
  until 500 ms have passed, so a player that signals all the time costs two questions a second, and the last state
  is never lost. `SetPosition` uses the next answer.
- Nothing asks for the position while something plays: the phone counts on by itself (`MprisPlugin.kt` 129-135).
- Skipped: `playerctld`, which repeats the others, and `org.mpris.MediaPlayer2.kdeconnect.*`, players on phones.
- The name on the phone is the player's `Identity`, or the end of its bus name. A second one with the same name gets
  ` [2]`, as in KDE Connect.
- **Limits:** 16 players; 100 characters for a name, 200 for each text; 8 actions of phones wait, more are dropped.
  Questions only set a mark and do not count there; the list goes to a phone at most once in 500 ms.
  A list that comes too early is not dropped: it goes out once after the 500 ms, with the players of that moment. The
  empty list at turning off does not wait.
- **Costs that remain:** while a phone is connected, each change of a player wakes this computer and sends a packet
  that wakes the phone's radio, also if nobody looks. And a `GetAll` can be large for a moment, because some players
  put a whole cover into it.
- **CLI:** `deskweave media` prints the players that phones see, and the reason if it does not work: `there is no
  session bus` or `nothing plays`. Turning on and off is `deskweave feature on media-receive`.
- **macOS:** players of other apps are only visible through a private framework (`MediaRemote`), or app by app with
  an Automation permission. We use neither.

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
  "command": ""}}`, and `canAddCommand: false`. Sent when a device is ready, when a phone asks, and after a change;
  turning on is one, turning off sends `{}`.
- `command` is always empty. The app wants the field (30) and would show the program line on its screen and save it
  (121-125), and it can hold a password.

**Rules**
- **Nothing from the network can add, change or choose a program.** Only a `key` that is in the list counts.
- **The key is random, 128 bits.** On the phone, any web page or other app may open
  `kdeconnect://runcommand/<device>/<key>`, and the app then starts it without a question (`RunCommandUrlActivity`
  is exported and browsable). Our device ID is public on the network, so a key made from the name could be guessed.
  The app can copy this address (`RunCommandActivity.kt` 102). The user page says: treat it like a key; removing the
  command makes it useless.
- No shell. The program and its arguments are started as written; who wants a shell writes `sh -c`.
- Home folder as working folder, no input, output thrown away, a process group of its own, the environment of the
  daemon as it is. It goes on when the daemon ends. (For plan 06: a systemd unit needs `KillMode=process`, else
  systemd ends the programs with the daemon.) The result is kept in memory for `deskweave commands`; nothing is sent
  back.
- Limits: 20 commands; name 60 characters; 32 arguments; a line of 4 KiB; a key over 64 bytes is dropped. For each
  device 5 starts at once, then one each second. 8 programs run at a time; more are refused. 08b's `may_show` does
  the counting; it moves to `limits.rs`.
- tokio's `process` feature waits for the end without a thread and adds no crate.
- **Errors:** `the name is already used`; `there is no command 7`; in the list `last: ended with code 1` or `last:
  could not start, "wpctl" was not found`.
- **macOS:** starting a program needs no permission. But macOS may count a program that Deskweave started as part of
  Deskweave, with its Accessibility permission. The user page says so. If the system or an administrator does not
  allow a program, the list shows that it failed, and nothing else is tried.
- The user page has examples for Linux: lock, suspend, volume up, stay awake for an hour.

**Done when**
- [ ] A tap in the real app starts the program; an unknown key, a flood and shell characters start nothing else.
- [ ] A started program goes on when the daemon ends. No process is left over (zombie), and the thread count stays
      at one after 100 starts (called directly, below the start limit).

## 08d4: `kvm-phone`

`kdeconnect.mousepad.request` goes to the KVM task, as `deskweave.kvm.*` does, and from there to its input backend.
**The two switches are apart:**
- The backend is open while `kvm-receive` **or** `kvm-phone` is on. Neither turns the other on or off; with
  `kvm-phone` on, `stop_receiving` ends the sessions but no longer closes the backend.
  `shutdown` closes it itself then; today it does so only through `stop_receiving`.
- `kvm-phone` never opens or keeps the socket of the input lane; `kvm-receive` and driving another computer do, as
  today. So `close_unused_lane` asks for `kvm-receive`, not whether the backend is open.
- `deskweave.kvm.*` counts only with `kvm-receive`;
  `kdeconnect.mousepad.request` counts only with `kvm-phone`. So with `kvm-phone` alone no paired device can press a
  letter, also not with a changed app.
- The user page says that `kvm-receive` lets **every** paired device use mouse and keyboard.
- `kvm-phone` alone needs the same permission: on GNOME and KDE with Wayland the desktop asks when it is turned on,
  on a Mac it is Accessibility. With `kvm-receive` on already, nothing is asked again.

| Field | Use |
|---|---|
| `dx`, `dy` | moves the pointer; must be finite, cut to 4000 (TwinDesk's limit) |
| `scroll: true` with `dy` | one wheel click, up if `dy` is over 0, down if under, as in KDE Connect (138-145). 0 does nothing; `dx` is ignored |
| `singleclick`, `doubleclick`, `middleclick`, `rightclick` | press and release; 20 ms between the two of a double click, for programs that miss a faster one |
| `singlehold`, `singlerelease` | the left button stays down, for dragging |
| `specialKey` | only 4 to 9, 12, 14 and 25: arrows, Page Up, Page Down, Enter, Escape, F5 |
| `key`, or a packet with `ctrl`, `alt`, `shift` or `super` | dropped |

- **The phone cannot type.** Nine keys, no letters, no shortcuts. It can still do what a mouse can.
- We send `kdeconnect.mousepad.keyboardstate` with `{"state": false}` when a device is ready and when the feature is
  turned on. The app then says that the keyboard is not supported (`MousePadActivity.kt` 250-264).
- The presenter's next, previous, full screen and Escape are special keys, so they work. Its zoom uses Ctrl and is
  dropped. `kdeconnect.presenter` is not in our lists, so the phone does not send the dot.
- **One hand at a time.** Packets are dropped while another computer drives this one, or this one drives another.
- **Motion from the phone never starts a crossing.** The KVM task remembers when it last injected motion of a phone.
  In `on_captured`, a `Captured::Push` within 500 ms of that, while nobody drives this computer, only calls
  `capture.let_go()`. The same for all backends, and the real mouse waits those 500 ms too.
- **A held button** belongs to one device; packets of others are dropped meanwhile. It is let go when
  - the same phone sends any click: release first, then a right, middle or double click is done as usual, while
    `singleclick` and `singlerelease` do nothing more;
  - 30 s pass without a packet (KVM's 3 s are too short: the app keeps the button down while the finger is lifted,
    `MousePadActivity.kt` 301-308, 463-466);
  - its link ends, it is unpaired, or `kvm-phone` is turned off (a policy counts from the next start);
  - another computer enters, or this one starts to drive another; the daemon stops;
  - the backend fails: then the system has let go already, and we forget it.

  `singlerelease` with nothing held is ignored; a second `singlehold` only starts the 30 s again.
- At most 250 packets a second for each device; more are dropped, except a release. `deskweave kvm` shows errors.

**Done when**
- [ ] Moving, clicking, scrolling, dragging and the presenter's buttons work from the real app.
- [ ] Pulling the network during a drag lets the button go; each switch alone lets in only its own packets.

## What a paired but malicious phone could do

| Feature | Worst case | What limits it |
|---|---|---|
| `phone` | a wrong battery level; a pop-up every 10 s with its text | the title always names the device; text cleaned |
| `media-receive` | pause or skip; **read what plays** here. Both also work on the phone's lock screen | off by default; six actions only; no page address |
| `commands` | start your listed commands at any time | off by default; list only from here; rate and number limited |
| `kvm-phone` | use this computer as a mouse, so nearly everything | off by default; own switch, no letters with it alone; the lock screen still asks for the password |

For a lost phone: `deskweave unpair`; the user page says it. An administrator can lock each id off. Turning on one
of the last three prints, in one line, what it allows and to which paired devices.

## TwinDesk tests

| File in `shared/test/` | Result |
|---|---|
| `battery-alerts.js` | **ported**: off by default, low once, ready again at 20 % or when charging, invalid levels, two phones apart, unpaired ignored. **Changed**: a new session does not start a new cycle; at most one warning in 10 minutes, a held-back one comes later. n/a: full battery; the desktop's own window, which 08b tests |
| `lazy-features.js` | **ported**: nothing loads while it is off. With all four off: no D-Bus connection, no program started, no input backend |
| `task-alerts.js` | **ported**: only paired devices get it, label only; the direction mark was ported in 08a. n/a: wrapper, watch slots, local API, because a shell and `ping` do it |
| `pcnow.js` | **ported**: reading only while a phone is there, first state, only known actions, nothing after it left. Changed: a paired computer may control too |
| `mediatray.js`, `perphone.js` | n/a, they are about the phone's player here; for 06 |
| `deck.js` | **ported**: "paths stay on this computer", the device cannot point a tile at its own path, no command lines from the device, an unknown id does nothing. n/a: layout, sliders, windows, OBS, saved sets |
| `phone-remote-pad.js`, `phonetype.js`, `trackpad-cue.js` | n/a: gamepad, typing on the phone from here, and TwinDesk's own Android page. **Ported** from `shared/phone-remote.js`, which has no other test: bounds of moves, and letting go when the phone leaves |
| `disconnect-alerts.js`, `locksync.js`, `keepawake.js`, `devctl-mesh.test.js`, `devctl-looking.js`, `devlocal-battery.js` | n/a: left out, see the first table |
| `proximity-lock.js`, `console-lock.js`, `unlock-peers.js`, `fullkvm-unlock.js`; `linux-remote-input-mods.js`; `deck-look.js`, `deck-android.js`, `deck-ios.js` | n/a: we never unlock; no modifier is ever pressed; looks and files of TwinDesk's own apps |

## Tests

No test reaches the real desktop: `dbus-daemon` and `DBUS_SESSION_BUS_ADDRESS` as in 08b, input only in Xvfb or a
headless compositor as in `tests/kvm.rs`.

**Unit:** every field missing, wrong, at and over its limit; the battery rule as a table; the action list; the 500
ms rule and the limits of pop-ups and starts, with a clock passed in; the key codes; the `commandList` string.

**Integration**, with a raw paired peer:
1. 08d1: battery in `devices`; one pop-up at 15 %, none after a reconnect; one with `notifications` off; `ring` and
   `ping` send exactly their packets; a device without the type gets a plain error.
2. 08d2: a fake player on the test's bus: list, state, each action, volume, seek; it leaves and comes back; two with
   one name; a reconnect without a question brings the list, then the states; no equal state twice by ourselves, but
   a question is answered each time; a player leaves and returns unchanged, and the phone gets its state; a changed
   owner; 1000 signals in a burst give few packets and the last state; a player that never answers delays no other
   one, nor a pop-up.
3. 08d3: a listed program really runs (it writes a file); failure and missing program are shown; a reconnect without
   a question brings the list; one goes on when the daemon ends.
4. 08d4: moves, clicks, wheel and keys arrive in Xvfb; each of the ways above that lets a held button go, by name.
   With a neighbour at an edge, the phone pushes there and nothing crosses; one second later the real mouse does.
   With `kvm-phone` alone, `deskweave.kvm.enter` and a letter do nothing and no lane socket is open; turning
   `kvm-receive` off leaves the touchpad working; with `kvm-receive` alone, `kdeconnect.mousepad.request` does
   nothing.
5. All: off and on over an open link; locked by the policy; an unpaired device does nothing.

**Attacks:** `action` = `Quit`, `Raise`, `org.x.Y`; a key with `../` or of 1 MB; 20 starts in a burst; `add`-like
fields in a request; `dx` = 1e308; hold and vanish; text with ESC and U+202E; a phone packet while another computer
drives. **Log check** with `DESKWEAVE_LOG=trace`: a marker in every text, name, argument and key never appears.

**Interop with the real Android app** (`scripts/interop-android.sh`):
- 08d1: `adb shell dumpsys battery unplug` and `set level 12` show in `devices`; after `ring`, with the screen on
  and off, and `ping` the phone's notifications or activities show them. Once with the screen off and `appops set
  <app> USE_FULL_SCREEN_INTENT deny`: a message, the alarm after a tap; else by hand.
- 08d2: a fake player on a private bus; `adb shell dumpsys media_session` holds its title. Else by hand.
- 08d3: `adb shell am start` with the `kdeconnect://runcommand/` address starts a program that writes a file.
- 08d4: if the touchpad page opens by a tap, as "Send ping" does today: a swipe moves the pointer of an Xvfb.
- By hand, for the owner: a warning on GNOME and Plasma; music in a browser; the presenter; a Mac with 08d4.

## Budgets

Existing limits stay. The sizes are guesses. If 08d2 goes over its memory row or adds a thread, stop and report.

| PR | Program | Idle cost, new rows in `scripts/budget.sh` |
|---|---|---|
| 08d1 | under 30 KiB | switched on with a phone that is quiet: the limits of the idle daemon |
| 08d2 | under 80 KiB on Linux, 0 on macOS | on, no phone: as idle. On, phone and paused player: at most 256 KiB more `RssAnon` (08b's test allows 128 for a first pop-up), CPU limit of the idle daemon, one thread |
| 08d3 | under 60 KiB | on, nothing running: as idle |
| 08d4 | under 20 KiB | alone: the limits of the row of `kvm-receive` |

## Files

New: `phone.rs` (d1), `bus.rs`, `media.rs` (d2), `commands.rs` (d3), `kvm/phone.rs` (d4), and a file in `tests/` for
each of the first three. Changed by one of them: `notify/linux.rs`, `kvm/service.rs` (d1, d2), `limits.rs`,
`docs/architecture.md` section 5 (d3: only `commands` may start a program), `kvm/mod.rs`, `kvm/sending.rs`,
`tests/kvm.rs` (d4), `scripts/progress.py`, the roadmap (the first). Changed by all: `features.rs`, `devices.rs`,
`packet.rs`, `identity.rs`, `daemon.rs`, `lib.rs`, `bin/deskweave.rs`, `Cargo.toml`, the budget and interop scripts,
`docs/features.md`, `docs/protocol.md`.

## Questions for the owner

08d3 and 08d4 give a phone control over the computer: they are not built before questions 1 and 2 are answered.
08d1 and 08d2 do not wait.

1. **Commands from the phone (08d3)?** Handy for lock, suspend and volume. But whoever holds the unlocked phone, and
   any app on it that learns the address, can start them, and so can every paired device, also a computer.
   Recommendation: yes, off by default, only from the list.
2. **Touchpad without a keyboard (08d4)?** A paired phone can then do nearly all that a mouse can. Recommendation:
   yes, with its own switch. Letters would need a plan of their own for keyboard layouts.
3. **No alert when a phone disconnects?** Recommendation: leave it out; it can come later.
4. **The phone's players from here: now in the terminal, or with the tray (06)?** Recommendation: with the tray.

## Read, not tried

- How often a phone really loses its link in a day, and how often browsers send `PropertiesChanged`.
- The media notification in the emulator, and that 08b's short connection leaves its pop-up on every desktop.
- That a phone from Android 14 on may lack the full-screen permission at first, what `ring` does then, and the
  `appops` name for it.
- That `let_go` is enough at an edge on GNOME and KDE when the motion is our own.
- That macOS counts a started program as part of Deskweave; and `loginctl lock-session` without a session number,
  from a daemon that the desktop started at login.
