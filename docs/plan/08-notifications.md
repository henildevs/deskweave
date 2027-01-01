# 08: Notifications

Revision 4, with 08b: no pop-ups on macOS for now, and what 08b found out.
Revision 3 passed gate 0 after two rounds.

> **Built:** 08a and 08b. 08c is not, it comes at the end of the [roadmap](00-roadmap.md). Since [05c](05c-choice-per-device.md)
> the switch for receiving belongs to each device: `deskweave allow <device> notifications`. Our pop-ups carry the name Weave
> now, and `Deskweave` counts as ours, too.

## Goal

- See a phone's notifications on the computer, with their icon. Dismiss them, press their buttons
  and reply. What disappears on the phone disappears here.
- Send this Linux computer's own notifications to phones and other computers.
- The phone runs the normal KDE Connect app. Nothing is installed or changed there.

Three PRs, one after the other. All need plan 05b on `main`:

| PR | Content | Platforms |
|---|---|---|
| **08a** | packets, list, text cleaning, CLI: read, dismiss, buttons, reply | Linux, Intel macOS |
| **08b** | pop-ups and icons | Linux only |
| **08c** | read this computer's notifications and send them | Linux only |

08a is useful alone. 08c adds a second D-Bus job with its own privacy questions.

**Not in this step:**
- Battery, ping button, media control, find my phone, lock and the other "small phone features".
  The roadmap lists them under 08; they get their own plan, **08d**. It needs 08b, because
  battery and disconnect alerts use the same pop-ups.
- Sending from macOS. There is no public API for it. TwinDesk reads the system's private
  notification database once a second with Full Disk Access
  (`mac-helper/Sources/macshare-helper/Notifs.swift`). That is polling, and a very wide
  permission. KDE Connect does not do it either (`sendnotificationsplugin.cpp`).
- Our own pop-up window, quiet hours, and copying one-time codes (TwinDesk `notifpop.js`,
  `notifrules.js`, `otp.js`). The desktop has its own "do not disturb". They can come after 06.
- Full chat history (`conversation`). The phone always sets `title` and `text` too
  (`NotificationsPlugin.kt`, "for compatibility"), and we use those.
- Notification history on disk. The list lives in memory only.

## References

**KDE Connect Android** 1.37.6, commit `bd357fe922c3a8578d7277369a4b682ed5e3280b` (the version our
CI runs; the check-out used for reading was 1.37.7, compared: nothing here differs), under `src/main/java/org/kde/kdeconnect/`. This is the authority for the packets:
- `plugins/notifications/NotificationsPlugin.kt`: what the phone sends and accepts.
- `plugins/receivenotifications/ReceiveNotificationsPlugin.kt`: what the phone shows.
- `backends/lan/LanLink.kt`, `LanLinkProvider.kt`: how the phone offers an icon.

**KDE Connect desktop** @ `86f967a4252e9f40f349d3d8619e9981cf7595ea`: `plugins/notifications/`,
`plugins/sendnotifications/`, `core/notificationserverinfo.cpp`. Our CI runs 25.12, which differs in
two places named below.

**TwinDesk** @ `1004343`: `linux/notifs.js`, `shared/linuxnotify.js`, `shared/notifacts.js`,
`shared/notif-guard.js`, `shared/notificon.js`, `shared/imgsize.js`.

**Notification servers**, read on their main branches: GNOME Shell
`js/dbusServices/notifications/notificationDaemon.js`, `js/ui/notificationDaemon.js`,
`js/ui/messageTray.js`; Plasma `libnotificationmanager/server_p.cpp`, `notification.cpp`,
`applets/notifications/`. And the freedesktop Desktop Notifications Specification 1.2.

## Decisions

| Topic | Decision |
|---|---|
| Linux pop-ups | `org.freedesktop.Notifications` over D-Bus, with the `zbus` we already lock |
| macOS pop-ups | none for now; the list, buttons and replies work from the CLI |
| `notify-rust` | not used (architecture section 8 changes; reasons below) |
| Threads | none added |
| Peer text | cleaned and cut once, when the packet arrives |
| Defaults | receiving off, sending off |
| Storage | memory only, at most 50 entries for each device |

### Linux: why zbus, and how

- **`zbus` directly: chosen.** The full build has it already through `kvm-portal`.
- `notify-rust` 4.19.1: needs `zbus` 6, so we would link two D-Bus stacks. On macOS it brings
  `mac-notification-sys`, see below.
- `notify-send`, as TwinDesk does: one waiting process for each pop-up with buttons, and text on a
  command line is visible to other users in the process list.
- Our own D-Bus client: the smallest, about 400 lines to own. This is the way back if the
  measurement below fails.

Rules, so that the D-Bus stack stays thin:
- `zbus` becomes an optional, Linux-only dependency that only `notifications` turns on.
- The connection to the bus is our own, `dbus.rs`, for all that talks to the session bus: notifications, the icon, and the
  portals of GNOME and KDE. `zbus` builds the messages, takes them apart, and passes them through the socket with their file
  handles. Its own `Connection` brings a server for objects along and made the daemon 400 KB larger; until 0.2.3 we used it.
- The address: the first socket (`unix:path`, `unix:abstract`) in `DBUS_SESSION_BUS_ADDRESS` that is there, or else
  `$XDG_RUNTIME_DIR/bus`. With another kind of address there is no bus for us, and the log says so.
- The greeting: `EXTERNAL` with the number of our user, then file handles, then `Hello`. Each step has 3 s.
  If the address has the number of the bus (`guid=`), it is compared with the one that the bus says. The app does the same.
- Limits: 1 MB for a message and 16 file handles in one. A message past them is read in pieces of 8 KB and thrown away, and its
  handles are closed. If it was the answer to a call, the call ends with an error. A message that cannot be read is left out.
- The connection ends, and begins again as after any loss, if nobody knows where the next message begins or if one says that it
  is longer than 128 MB, the most that the bus allows. A line of the greeting has 512 bytes at most.
- After 16 pieces all else on the thread has its turn, also in the middle of a message.
- The limit for the daemon on Linux goes down with this, from 4,755,456 to 4,456,448 bytes.
- No `#[proxy]`: we send a call and read until its answer comes. So signals and answers are handled in the order in which they
  arrived. Nothing is read while nobody waits; what comes stays in the socket.
- A signal counts only if its sender is the program that answered our last question: any program on
  the bus can send us one directly, past our match rules.
- The connection opens at the first pop-up, not when the feature is turned on. It stays open until
  the feature is turned off. Without pop-ups the feature costs no D-Bus at all.
- **Measure first.** The first commit of 08b is only the backend plus its budget rows. If it adds
  a thread, or more than 512 KiB of `RssAnon`, stop and report under Questions.

### macOS: what the system allows a plain program

- `UNUserNotificationCenter`: stops a program that is not in an app bundle
  (`bundleProxyForCurrentProcess is nil`, reported on Apple's developer forum). It is the proper
  way once we ship an `.app`.
- `NSUserNotificationCenter`: deprecated since macOS 11, and needs a bundle ID.
  `mac-notification-sys` gets one by pretending to be another app, Terminal by default
  (`objc/notify.h`). We do not impersonate another app.
- `CFUserNotificationDisplayNotice`: works without a bundle, but opens an alert box for every
  message.
- `/usr/bin/osascript`: no dependency, no thread, but see below.

**No pop-ups on macOS for now.** This is the default we chose; the owner can still change it. The
Mac has the list in the terminal and in the app. The backend is `none`, and `status` says so in plain words. No
icon is fetched there. The `.app` is there since 0.1.0 (plan 18a), and has none yet.

Why not `osascript`:
- The pop-up belongs to **Script Editor**: its name and icon, and its permission. Until the user
  allows notifications for Script Editor, macOS may show nothing, and `osascript` still reports
  success (users report this on macOS 15). We cannot detect it.
- No icon, no buttons, no reply. We are not told when the user dismisses it, and we cannot remove
  or replace it. All of this works from `deskweave notifications` instead.

The `.app` does not solve this by itself. Reports on Apple's forum say that a launch
agent gets "notifications not allowed" even from inside a bundle, and that the bundle must be
signed. That must be tried before a Mac gets pop-ups.

## Packets

Names and fields as in the Android app at the commit above.

### From the phone: `kdeconnect.notification`

| Field | Type | How we use it | Limit |
|---|---|---|---|
| `id` | string, or a whole number read as its decimal string (KDE Connect 25.12 sends one) | the phone's key; required | over 1024 bytes: drop the packet |
| `isCancel` | bool | gone on the phone: remove it here | |
| `appName` | string | shown; `Deskweave`: drop the packet, it is our own pop-up coming back | 100 characters |
| `title` | string | shown | 200 characters |
| `text` | string | shown | 1,000 characters |
| `ticker` | string | used when `title` and `text` are both missing | 1,000 characters |
| `silent` | bool | `true`: list only, unless it is on screen now (a timed-out pop-up is not) | |
| `isClearable` | bool | whether we may dismiss it | |
| `requestReplyId` | string | present: a reply is possible | over 128 bytes: no reply |
| `actions` | array of strings | buttons | first 3 usable; over 256 bytes: skipped; shown with at most 40 characters |
| `payloadHash` | string | tells whether the icon changed | over 64 bytes: ignored |
| `payloadSize`, `payloadTransferInfo` | top level | the icon, a PNG | 256 KiB |

- With `isCancel` only `id` comes along. A key that is too long is not cut, because a cut key could
  not be sent back.
- `payloadHash` is **never** used as a file name.
- `time` sets the order. Other fields (`groupName`, `conversation`) are ignored. A field of the wrong
  type counts as missing. The limits for text and buttons are TwinDesk's (`linux/notifs.js`,
  `shared/notifacts.js`); the byte limits are ours.
- The phone can leave out all text for an app (its privacy setting). Then we show the app name.

### To the phone

- `kdeconnect.notification.request` with `{"request": true}`: when a paired link is ready (it connects,
  or pairing completes on an open link), and when receiving is turned on. The phone answers with everything it shows now, all `silent`.
- `kdeconnect.notification.request` with `{"request": false}`: receiving is turned off. To every
  connected paired device that lists this type as incoming. The KDE Connect apps ignore it.
- `kdeconnect.notification.request` with `{"cancel": "<id>"}`: dismissed here.
- `kdeconnect.notification.action` with `{"key": "<id>", "action": "<label>"}`: button pressed.
- `kdeconnect.notification.reply` with `{"requestReplyId": "<id>", "message": "<text>"}`: a reply.

Details:
- `cancel` holds **the ID as a string**. The README of the desktop plugin says a boolean plus `id`;
  the code on both sides uses the string. Follow the code.
- The phone finds a button by its exact label. We send back the label as it came, not the cleaned
  one, which is only for the eye.
- **A reply ID works once**: the phone forgets it after use. We drop it when a reply is sent, and
  take the new one from the next update.
- Each packet goes out only if the device lists its type in `incomingCapabilities`.

### Between computers, and to phones (08c)

The same `kdeconnect.notification`, as in `dbusnotificationslistener.cpp`:
`{"id", "appName", "ticker", "title", "text", "isClearable": false, "silent": false}`.
- The phone needs `id`, `appName` and `ticker`, and shows `ticker`. So `ticker` is
  `"<title>: <text>"`.
- `id` must be a whole number as a string; the phone uses 0 for anything else. A new notification
  gets the next number. The first is
  2^30 plus the Unix time in seconds modulo 2^29, so that after a restart the daemon does not
  overwrite an unread one on the phone. One that replaces another gets its `replaces_id`.
- Known limit: an app's update can show as a second notification. KDE Connect has it too.
- `isClearable` is false because the receiver cannot dismiss it: we never learn the server's ID.
- No icon in 08c. Most apps send raw pixels, which would need a PNG encoder.
- The phone's "Receive notifications" plugin is **off by default** in the KDE Connect app. The user
  documentation says where to turn it on.

## 08a and 08b: receiving

### State (`notify/mod.rs`)

One `Store`, with no I/O, unit-tested without a desktop. For each device a list of entries, newest
last: our number, the phone's key, the cleaned texts, the raw button labels, the reply ID,
`clearable`, the icon file, and the desktop's ID while it is on screen.

- `handle_packet` in `devices.rs` parses and cuts the packet and applies it to the `Store` directly;
  then it wakes the pop-up task. There is no event queue, so one device's flood cannot push out
  another device's `isCancel`.
- **Our numbers are never used twice while the daemon runs.** `reply 3` must not reach another person.
  So an update with another app name or title, or with another text and no title, gets a new number.
- The order is that of the phone's `time`: a phone lists its most important notification first.
- Entries are looked up by device **and** key. Two devices can use the same key.
- An update with nothing new to show makes no D-Bus call (KDE Connect compares the same way,
  `notification.cpp` `show()`).
- The 51st entry of a device pushes out its oldest and closes that pop-up (TwinDesk keeps 50).
- **Connection lost:** the entries and pop-ups stay, without reply IDs. A short Wi-Fi gap must not
  wipe unread messages. After the reconnect a phone lists everything again; after 5 s we send `request`
  once more, and at 10 s we remove what it did not mention. Only for a device that lists
  `kdeconnect.notification.reply` as incoming, so a phone: computers never answer `request`.
- **Unpaired, or receiving turned off:** everything of that device, or all, is removed at once.

### Text from the peer (`notify/clean.rs`)

One function, used for everything that is shown or printed:
1. Tab becomes a space. CR LF, CR, U+2028 and U+2029 become a line break.
2. Removed: all other control characters (C0, DEL, C1), the direction controls U+202A to U+202E and
   U+2066 to U+2069, the invisible U+200B, U+2060 to U+2064 and U+FEFF, and the tag characters
   U+E0000 to U+E007F. U+200C, U+200D, U+200E and U+200F stay: scripts and emoji need them.
3. Titles, app names and buttons: line breaks become spaces. Text: at most two in a row.
4. Trim, then cut to the limit at a character boundary, with `…` at the end. Escaping comes after.

Because ESC is gone, printing the list in a terminal is safe.

**Markup.** The specification allows markup in the body only.
- Body: when the server lists `body-markup`, replace `&`, `<` and `>` by their entities
  (GNOME shows the entities of quotes as they are).
  When it does not, send it as it is. Plasma shows the body as rich text with links and local
  images, so an unescaped message could forge a link.
- Title: never escaped. Plasma shows it as plain text and GNOME escapes it itself.

**Nobody can pretend to be a local app.** Our pop-ups always carry the app name `Deskweave`, and
the first body line is always `<device name> · <app>`. TwinDesk's `_show` has them the other way
round, but then a long name of an app could push the device out of sight.

### Showing on Linux (`notify/linux.rs`)

`Notify("Deskweave", replaces_id, "", title, body, actions, hints, -1)`:
- `expire_timeout` -1: the desktop decides how long it stays.
- Hints: `urgency` 1; `image-path` with the icon file; `resident`, as KDE Connect sets
  (`notification.cpp`), else one click makes GNOME close all of our pop-ups;
  `x-kdeconnect-source-device` with the device name. KDE Connect sets and checks this last one, so
  a `kdeconnectd` from 26.08 on, on the same computer, does not send our pop-up back
  (`dbusnotificationslistener.cpp`). For older ones we drop what comes from the app `Deskweave`.
- **A silent update** uses `replaces_id`. **One that should alert** closes the old pop-up and calls
  `Notify` with 0: Plasma keeps a replaced pop-up hidden once it has timed out
  (`abstractnotificationsmodel.cpp`), so later messages of a chat would never pop up. Only another
  title or text alerts; other buttons, a new reply ID or another icon change an open pop-up.
- **GNOME Shell shows its banner at each `Notify`, also with `replaces_id`.** So it gets no silent
  updates: its pop-up keeps the old text, and the next one that alerts shows the newest. We know it
  by the name `gnome-shell` in `GetServerInformation`. For every desktop: nothing is sent if the
  user would see no change.
- **A silent change never takes a pop-up away**, also not one of the title: the user may not have
  read it yet. It is replaced where updates work, and stays as it is on GNOME.
- **A pop-up is outdated** when its title, text or buttons are not those of the entry any more, or
  when a change of it was not confirmed. A button on it sends nothing to the phone: "Approve" could
  mean something else by now. Instead the current one pops up, also over the limit below, and the
  user decides on what they see. A typed reply is still sent if only the text or the buttons
  changed; if it can be another person, the current one pops up too.
- Buttons: keys `a0`, `a1`, `a2`. The raw label is sent. In the CLI, a button counts only if the
  notification still says what the last list showed.
- Reply: only when the server lists `inline-reply` (Plasma does, GNOME does not). Then the action
  `inline-reply` with the label `Reply`, and the signal `NotificationReplied(id, text)`. Without
  it there is no reply button; the CLI replies. After a reply the pop-up is drawn again without it,
  because the reply ID is used up.
- What the server can do is asked once for each connection, and again when the server changes. We
  ask the bus for its unique name (`GetNameOwner`) and send everything there, so a number of one
  server never reaches another. If the server changes during a `Notify`, nobody knows whose number
  the answer is, so the notification is only in the list. An answer counts only from that name or
  from the bus itself.

One task sends pop-ups, one after the other, always the newest state of an entry. It never waits for
one icon while others could be shown. A call that takes over 3 s is given up, and `status` says that
the service is not answering. That pop-up and those that waited are not tried again; the next
notification is. If the answer still comes, that pop-up is closed, unless it was an update of one
that we know. If the service refuses one, only that one is lost, and `status` stays `dbus`. If
receiving is turned off while we ask what the service can do, nothing is shown any more.
`CloseNotification` is sent without waiting for an answer. Turning off waits up to 4 s for all this,
less than the 5 s of the command.

Signals are matched with sender `org.freedesktop.Notifications`, the path and the interface:

- `ActionInvoked`: send the action.
- `NotificationReplied`: send the reply.
- `NotificationClosed`, any reason: the entry stays in the list, and **nothing is sent to the
  phone**. Reason 1 (timed out): keep the desktop's ID, only to close it with `CloseNotification`
  later, because Plasma keeps it in its history. Other reasons: forget the ID.
- `NameOwnerChanged` for the server: forget all desktop IDs. A new server may give the same number
  to another app.

**Closing a pop-up does not dismiss on the phone.** `deskweave notifications dismiss` does, and
so does the app. Neither KDE Connect's pop-up nor TwinDesk's Linux one does it, and GNOME's
"Clear" button or a stray click would otherwise delete unread messages on the phone.

- An ID that is not ours is ignored.

### Icons (08b, except the release rule)

- Fetched with the existing `payload::fetch`, limit 256 KiB. The phone draws icons at 128 pixels or
  less.
- **Fetch at once, also for silent ones.** The phone gives each icon its own port in 1739-1764 and
  waits 10 s. Only 25 are usable (1739 to 1763), and without a free one it does not send the
  notification at all. So, for
  each device: 4 fetches at a time and at most 21 waiting. An icon that is not here 3 s after its packet is given
  up, and the pop-up shows without it.
- **An icon we do not want, or gave up on, is released: connect to its port and close.** That ends the
  phone's wait. This holds in 08a and on macOS too, where no icon is fetched.
- The phone sends a picture only when its hash changes for that key. So: the hash we hold, keep the
  icon; a payload, fetch it; otherwise, no icon. After a reconnect it can send the same one again.
  Then its port is only released.
- Releasing counts as one of the 4 calls too.
- Checks before a file is written: the PNG signature, and an `IHDR` with width and height from 1 to
  1024 (TwinDesk `imgsize.js` `PIXELS.ICON` allows the same number of pixels). We do not decode it.
- The file: `<runtime folder>/icons/<icon number>.png`, mode `0600`, folder `0700`. The name never
  comes from the peer; KDE Connect uses `payloadHash` for it, we do not. Icons
  have their own counter: a new icon gets a new number, because desktops cache by path.
- Deleted with its entry. The folder is emptied when receiving starts and stops, and when Deskweave
  starts, also with receiving off. At most 4 MiB for each device; over that, no icon.
- While there is no notification service, no icon is fetched. So the first pop-up after it comes
  back has none.
- A cancel that arrives during a fetch wins: nothing is shown.
- macOS: icons are not fetched, because nothing would show them.

### Floods

For each device: 5 pop-ups at once, then 1 for each second. More go to the list without a pop-up.
It is computed from the clock. Every `Notify` call counts, also a silent update; closing never does.
An update of an open pop-up is sent only when all 5 are free again, so updates never take the place
of news. Until then it waits, and only the newest one is sent. That is the only timer, and it exists
only while an update waits.

## 08c: sending (Linux)

- **Who gets them:** a device accepts from the moment it sends `{"request": true}`, until
  it has no link, is unpaired, or sends `{"request": false}`. A replaced link changes nothing: the
  phone does not ask again. The phone and `kdeconnectd` send the first when
  their receiving plugin starts. A capability is not enough: it is listed also while receiving is
  off, and private text would go to a device that did not ask. We remember it while sending is off.
- A second D-Bus connection becomes a monitor (`BecomeMonitor`) with one rule: method calls to
  `org.freedesktop.Notifications.Notify`. It is open only while sending is on **and** a paired,
  connected device accepts (TwinDesk's `_watch`). Queue: 8 messages.
- A bus that refuses monitoring: backend `none` with the reason. No fallback.
- Skipped:
  - ours (app name `Deskweave`), any with the hint `x-kdeconnect-source-device`, and any with the
    hint `x-kde-appname` = `kdeconnect` (25.12): no loops, also not through a third computer;
  - with the hint `x-shell-sender`: GNOME's service calls GNOME Shell with a copy of each
    notification (`notificationDaemon.js`), so the monitor sees each one twice;
  - from a muted app; without a title; the same app, title and text within 15 s (`notif-guard.js`).
- The body becomes plain text: the tags `b`, `i`, `u`, `a` and `img` are removed first, then
  the five entities decoded once. Then the same cleaning and limits as above.
- At most 10 at once, then 1 for each second. A broken local app must not flood the phone.
- `hideText`: only the app name and the title are sent, also in `ticker`.
- An incoming `{"request": true}` is not answered with a list: we keep no copy of this computer's
  notifications. An incoming `cancel` is dropped.

## Privacy

- **Never logged, at any level:** titles, texts, tickers, app names, button labels, replies, the
  phone's keys (they hold package names, sometimes a contact), `payloadHash` and icon paths. Logs
  may hold the device ID, our own number, counts and sizes.
- The types in `notify/` that hold this text have no derived `Debug`, so they cannot slip into a log
  line. `link.rs` logs a `serde` error that can quote a value: log only its line and column.
- zbus writes whole messages to `tracing` at trace level. They must not reach our log: tracing's
  `log` feature stays off, and a test proves it.
- Text is never put on a command line or in the environment. The CLI reads a reply from stdin.
- `status` shows counts only. Only `deskweave notifications` prints text, over the control socket,
  which only the same user can open.
- What the lock screen shows is the desktop's setting. The user documentation says so.
- **While receiving is off, the phone still sends every text**, and they are dropped unread. To stop
  it, turn off "Notification sync" for this computer in the phone's app. The user page says so, and
  that icons then hold the phone's ports for 10 s, which can delay other transfers.
- 08c sends the notifications of every app that is not muted, and may include codes and private
  messages. `deskweave notifications send on` says this in one line and names the devices that
  receive them. GTK and portal apps on GNOME use another interface (`org.gtk.Notifications`), which
  the monitor does not see.
- `hide-text` still sends titles, and a mail's title often holds the one-time code. The command's
  output and the user page say so.

## Settings, CLI and control

`config.json`:
`"notifications": {"receive": false, "send": false, "hideText": false, "muted": []}`.
`muted` holds app names, at most 500, each up to 100 characters. The last three come with 08c.

```
deskweave notifications                      settings, backend, and the list with numbers
deskweave allow|deny <device> notifications  since 05c, before: notifications receive on|off
deskweave notifications dismiss <n>
deskweave notifications action <n> <button>  1, 2 or 3
deskweave notifications reply <n>            from stdin, up to 5,000 characters, without its last newline
deskweave notifications send on|off          08c
deskweave notifications hide-text on|off     08c
deskweave notifications mute|unmute <app>    08c
```

Control command `notifications`, with no argument or exactly one of: `{"receive": bool}`,
`{"dismiss": n}`, `{"action": {"n", "button"}}`, `{"reply": {"n", "text"}}`, `{"send": bool}`,
`{"hideText": bool}`, `{"mute": app}`, `{"unmute": app}`. It returns
`{"receive", "send", "hideText", "muted", "backend", "reason", "items": [{"n", "device", "app",
"title", "text", "buttons", "canReply", "onScreen"}]}`.
- `dismiss` always removes the entry here. It also sends `cancel` if `isClearable` is true and the
  device is connected; entries from a computer never have it. Dismissed while the
  phone is away, it comes back when the phone lists it again.
- `items` holds the newest first, at most 50 for each device. `backend` is `dbus` or `none`, and
  `none` has a `reason`.
- Errors: `NotFound` for an unknown number; `BadState` when the device is not connected (except for
  `dismiss`), or the
  notification has no such button or no reply; `BadArgs` for an empty reply.

## Feature switch

| | `notifications-receive` (08a) | `notifications-send` (08c) |
|---|---|---|
| Cargo feature | `notifications` | `notifications` |
| Default | off | off |
| Needs | nothing | nothing |
| Incoming | `kdeconnect.notification` | `kdeconnect.notification.request` |
| Outgoing | `kdeconnect.notification.request`, `.reply`, `.action` | `kdeconnect.notification` |
| macOS | yes | shown as `not built in` |

- Turning `notifications-receive` off: closes our pop-ups (Linux), ends the fetches and the pop-up
  task, closes D-Bus, and empties the list and the icon folder. The end of the program does it too.
- Turning `notifications-send` off: closes the monitor connection.
- Budget lines: see Budgets.
- 08a: `notifications = []`, part of `full`; the backend is always `none`. 08b makes it
  `["dep:zbus"]`.
- `payload.rs` is now built with `clipboard` **or** `notifications`.
- On macOS, 08c's packet types are not advertised.
- The build without `kvm-portal` gets zbus only if `notifications` is built. The minimal build does
  not get it.
- The feature powerset in CI grows from at most 16 to at most 32 runs.

## Dependencies

| Crate | Version | Features | Target |
|---|---|---|---|
| `zbus` | `=5.19.3`, optional | `default-features = false`, `tokio` | Linux |

No new crate in `Cargo.lock`, and nothing new on macOS. `zbus` is added to `tests/deps.rs`. A test checks that
`Cargo.lock` holds exactly one `zbus`.

## Files

Create in `crates/deskweave/`: `src/notify/mod.rs` (store, limits, controller), `clean.rs`,
`linux.rs` (08b), `monitor.rs` (08c), and `tests/notifications.rs`.

Change: `src/features.rs`, `devices.rs`, `packet.rs`, `identity.rs` (config), `daemon.rs`, `lib.rs`,
`bin/deskweave.rs`, `Cargo.toml`, `tests/deps.rs`, `scripts/budget.sh`,
`scripts/interop-kdeconnect.sh`, `scripts/interop-android.sh`, `.github/workflows/ci.yml`.

Documents: `docs/protocol.md` (the packets above); `docs/architecture.md` section 8 (`zbus`
instead of `notify-rust`); `docs/plan/00-roadmap.md` (08a, 08b, 08c, and 08d for the small
phone features); a user page with the phone's plugin and the privacy notes.

## TwinDesk tests to port

`shared/test/notif-guard.js` (08c):
- **ported**, 5 cases: the first goes, repeats are dropped, in and out are counted apart, other text
  goes, it goes again after the window.
- **ported**: "is it ours", with our own name and hint, for what comes in (08a) and goes out (08c).

`linux/mesh/test/notifs-pool.js`:
- **ported** in 08a: receive off shows nothing. The relay half is n/a, we never relay.
- **ported** in 08c:
  - echo suppression;
  - the monitor runs only while a device accepts and we send;
  - a device that does not accept is not sent any (its `request` instead of `notif.policy`);
  - muted apps and hidden text are not sent;
  - one connected device, both ways, once;
  - the full meshes of three and of five, as one test: each receiver shows it once, with the name
    of the sending device.
- n/a: partial mesh, ring, legacy peer, and "relayed from a device not taken". Relaying between
  computers is plan 15.
- n/a: each pair its own switches. Per-device switches came with 05c.

Others in `shared/test/`:
- `imgsize.js`: the PNG cases for the icon limit **ported**. Other formats n/a: KDE Connect icons
  are PNG. Clipboard cases were handled in 03b.
- `notif-from-apps.js`: "kept across a reload" **ported** for `muted` (08c). The rest n/a: it hides
  one device's app on the receiver, and the phone's KDE Connect app filters per app at the source.
- `notif-look.js`: n/a, we have no pop-up window of our own.
- `otp.js`: n/a, copying codes is not in this step.
- `task-alerts.js`: one case **ported**, a title with U+202E (TwinDesk refuses it, we remove the
  character). The rest moves to plan 08d.
- `battery-alerts.js`, `disconnect-alerts.js`, `mediatray.js`, `phone-remote-pad.js`,
  `phonetype.js`, `trackpad-cue.js`, `locksync.js`, `keepawake.js`: n/a here, they are small phone
  features and move to plan 08d.

## Tests

**No test may reach the real desktop.** `tests/notifications.rs` starts its own `dbus-daemon` with
a temporary address and a small fake notification server on it. The helper that starts a daemon
always sets `DBUS_SESSION_BUS_ADDRESS`, to an address where nothing is unless the test has a bus.

**Unit:**
1. Every packet field: missing, wrong type, at the limit, over the limit.
2. Cleaning, as a table: ESC sequences, NUL, U+202E, U+2063 between digits, CR LF, a family emoji
   and Hebrew text kept whole, a cut inside a multi-byte character.
3. Escaping with and without `body-markup`; the title is never escaped.
4. Store: the same key on two devices; numbers never repeat; update, no change, cancel, cancel of an unknown ID, the 51st entry, silent new, silent
   update of one on screen, lost link and resync, unpair.
5. The rate limit and (08c) the guard, with a clock passed in.
6. The PNG header: 0, 1, 1024 and 1025 pixels, a short file, a wrong signature.
7. (Was the macOS script.)
8. 08c: markup to plain text; the IDs; the ticker.

**Integration** (raw paired peer; 08b adds the fake server). 08a: 4 and 5 through the CLI, 6, 9, 10,
and of 3 the `dismiss` part. 08b: the rest.
1. A notification shows with title, body, buttons and icon, and the icon bytes are equal.
2. A silent update replaces it (same desktop ID). One that alerts, also after a time-out, gets a new
   ID and closes the old one. `isCancel` closes it, also after a time-out.
3. Closed for any reason, also ten at once after a click on GNOME: no `cancel`. `dismiss` sends exactly
   one, with the ID as a string; for one that is not clearable it only removes the entry.
4. A button sends the raw label, with U+2063 inside. A press after the text or the
   labels changed sends nothing, and the current one pops up.
5. An inline reply sends the reply ID and the text; a second reply fails until an update comes.
   A server without `inline-reply` gets no reply button, and the CLI reply works.
6. The daemon sends `request` on connect, after a first pairing on an open link, and when receiving
   is turned on over an open link; `{"request": false}` when it is turned off.
7. The server restarts: a close signal for a reused number sends nothing to the phone.
8. No server, or one that never answers: the list still works, and nothing else is delayed.
9. Two paired devices with the same `id`: cancel, dismiss, action and reply never cross.
10. A numeric `id` works. An `appName` of `Deskweave` is dropped. A computer's entries survive a
    reconnect.
11. Off and on over an open link, and an icon that came too late: the icon rules above hold.
12. Turned off: pop-ups closed, icon folder empty, D-Bus closed, thread count unchanged.

**Attacks.** 08a: 1, 2 (in the list), 3 (entries and memory), 8. 08b: all.
1. An unpaired device's notification does nothing.
2. `<a href>`, `<img src="file:///...">` and `&` in every field arrive as plain text.
3. 500 different notifications in a burst: at most 50 entries, a bounded number of pop-ups, bounded
   memory, and a ping on the same link is still answered within 1 s.
4. `payloadHash` set to `../../x`: no file outside the icon folder.
5. Icons: 256 KiB plus one byte declared, a header of 60000 x 60000, not a PNG, half a file, a port
   outside the range: shown without an icon, no file left.
6. 40 icon offers that never answer: at most 4 connections at once, all pop-ups still come,
   and another device's icon is not delayed.
7. A signal for an ID that is not ours sends nothing.
8. **Log check:** a marker word in every text field, in the ID, the hash and the reply never appears
   in the daemon's output with `DESKWEAVE_LOG=trace`. It is also in no command line.

**Integration, 08c:** the ported cases above; a device that only lists the capability gets nothing, and
one that sends `{"request": false}` gets nothing more;
a replaced link without a new request keeps getting them; GNOME's double call sends once; a muted app and
`hideText`; the monitor closes when the last able device leaves; a 5 MiB image hint is read and the
memory given back; the log check again.

**Interop:**
- `ci.yml`: the Linux test job needs `dbus-daemon`.
- `interop-kdeconnect.sh`: `kdeconnectd` with "Send notifications" on shows us one of its desktop's
  notifications; ours reaches its "Receive notifications".
- `interop-android.sh`: allow notification access with `adb shell cmd notification allow_listener`
  **before** the phone connects, post one with `adb shell cmd notification post`, and see it in our list. Dismiss it here; it is
  gone from `dumpsys notification`. If the emulator's shell notification cannot be used, use another
  app's, and say so under Deviations.

"Shows us one" and the Android check belong to 08a, `dbus-daemon` to 08b, "ours reaches" to 08c.

**By hand, for the owner:** a chat reply and a "Mark as read" on GNOME and on Plasma; the phone's
plugin for 08c.

## Budgets

- Existing limits stay. Expected growth, to be measured: under 150 KiB for the Linux daemon, since
  zbus is linked already, and under 60 KiB on macOS.
- New Linux rows (the first with 08a, the second with 08b):
  - receiving on, no pop-up yet: the limits of the idle daemon, and one thread;
  - receiving on, one pop-up on screen of the fake server: at most 128 KiB more `RssAnon` than
    idle, one thread, idle CPU as now. Until 08c nobody in `budget.sh` can send a notification, so
    the test `a_pop_up_costs_little` holds these limits;
  - 08c: sending on, one device connected, nothing happening: the same limit.
- For information in the PR: the size of a build with `notifications` and without `kvm-portal`
  (about 1 MiB more is expected, as `budget.sh` notes for the portal stack).
- The minimal build does not grow.

## Done when

**08a**
- [ ] A phone's notifications are listed; dismiss, buttons and reply reach the phone; what goes on the
      phone goes here.
- [ ] Every attack test passes, and the log check covers every field.
- [ ] No thread added, no new crate in `Cargo.lock`, budgets pass with the new rows.
- [ ] The minimal build has no D-Bus code; every feature combination passes clippy.
- [ ] The feature turns off cleanly, and the policy can lock it.
- [ ] Interop passes with the real Android app; `docs/protocol.md` has the packets.
- [ ] The PR body has the test mapping.

**08b**
- [ ] They pop up on Linux with icon and buttons. A Mac says why it has none.
- [ ] Closing pop-ups changes nothing on the phone.
- [ ] A second message of the same chat pops up again, on GNOME and on Plasma (by hand).

**08c**
- [ ] This computer's notifications reach a phone and another computer, each once, never back.
- [ ] Muted apps and hidden text never leave the computer.
- [ ] A device that did not ask gets nothing. The monitor runs only while a connected device accepts.
- [ ] The user page says what is sent, and how to allow it on the phone.

## Known limits

- GNOME and most small desktops have no reply field in notifications. There, reply in the app
  or with the command.
- Icons can be missing for what the phone showed before receiving was turned on.
- A reply typed into a pop-up while the phone has no link is lost; the log says so.
- On GNOME a pop-up can show an old text or name, if the phone changed it silently. Its buttons then
  bring the current one.
- If the notification service is replaced in the moment when it shows a pop-up, that one can stay
  without working buttons.
- A desktop that hangs for longer than 4 s while receiving is turned off keeps its pop-ups. The same
  after a crash of Deskweave.
- Read in source only, not tried: `UNUserNotificationCenter` from a signed bundle.
