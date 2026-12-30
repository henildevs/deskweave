# 05c: A choice for each device

Revision 3, after gate 0. **Built:** 05c and 05d. What was only read is marked at the end. Fits the code
with 08b (pop-ups) in it.

## Goal

Each paired device gets its own choice of features, and nobody meets a feature that fits none of their devices. A user
with one MacBook and one phone who wants to share the clipboard only with the MacBook types one line on each of the
two computers: `deskweave allow MacBook clipboard` (there with the name of the other one).

Two PRs, each useful alone:

| PR | Content |
|---|---|
| **05c** | the choice for each device: saved, checked in one place, told to the other device; `allow` and `deny`; `accept` says that the device may do nothing yet |
| **05d** | what is offered: only what fits the device, after pairing and in `devices` and `features`, and the data for the window (06) |

### Left out

| Candidate | Why |
|---|---|
| A switch for the whole computer beside the one for each device | Two switches for one thing: "allowed, but off" is a riddle. See decision 1. |
| Setting the other computer's choice from here, as TwinDesk does | A paired device could then give itself rights. Each computer decides for itself. |
| A new packet for "my choice has changed" | The phone would not know it. A new connection works with every KDE Connect program. Between two Deskweaves a new identity on the open link would do, but that is a second way to stop things, for a change that is rare. |

## References

**KDE Connect Android** 1.37.6, commit `bd357fe922c3a8578d7277369a4b682ed5e3280b`, under
`src/main/java/org/kde/kdeconnect/`:

| What | Where |
|---|---|
| A plugin is there if one packet type matches our lists; empty lists mean "everything" | `plugins/PluginFactory.kt` 53-69 |
| The phone does not send a type that we do not list | `Device.kt` 141-142, 550-553 |
| An identity packet on an open link goes to the plugins, and no plugin takes it | `Device.kt` 443-486 |
| Our lists are read when a link starts; if they changed, the plugins are loaded again | `Device.kt` 328-369, 406-441 |
| A link that ends is forgotten only 300 ms later. A new one before that **replaces** it: the lists are stored, but the plugins are **not** loaded again | `backends/lan/LanLink.kt` (`startListening`), `LanLinkProvider.kt` 407-429, `KdeConnect.kt` 215-225 |
| A second announcement from one address within 1 s is ignored | `LanLinkProvider.kt` 202-236, 675 |

**KDE Connect desktop**, commit `86f967a4252e9f40f349d3d8619e9981cf7595ea`, `core/device.cpp` 304-330, 333-360, 390:
the same, each plugin on or off for each device.

**TwinDesk** `1004343`, `shared/`: `consent.js` (a switch for each device, feature and direction; `any` = on for one
of them), `sidebar-model.js` 9-31 (pages only for a phone or only for a computer), `modules.js` (what is off is not
loaded). There the "settings" are those of the selected device, and a device without its own choice takes them over;
only some features start off (`FRESH_OFF`). Here all start off, and there is no selected device.

## Decisions

1. **The switch for the whole computer goes away.** A feature works with a device if it is built in, not locked by the
   administrator, and allowed for this device (and so is what it needs). A feature **runs** if it is allowed for at
   least one paired device. Else it is off exactly as today: no socket, no clipboard watching, no input backend. Only
   `mdns` keeps its switch, as it belongs to no device. (Later `icon` and `arrivals` came, for the same reason.)
2. **Taking away everywhere** stays possible: `deskweave feature off <word>` is `deny` for every device and takes the
   same words, so `clipboard` takes the images too. `feature on clipboard` changes nothing and says which command to
   use, because it would have to guess the device. `feature on|off mdns` works as before.
3. **What a device may do is fixed for as long as a link lives.** A change closes the link, and a new one starts by
   itself. So the phone reads the new lists, held keys are released, the mouse goes home, and all of that is the code
   that runs today when a link is lost. No second way to stop things.
4. **The kind of a device decides only what is offered first.** `phone` and `tablet` are phones, `desktop` and
   `laptop` are computers. For any other word (`tv`, `unknown`, nonsense) everything is offered. `allow` never looks
   at the kind, and the gate does not either.

## The words

| Word | Features | Offered for | What we print |
|---|---|---|---|
| `clipboard` | `clipboard`, `clipboard-images` | both | share copied text and images, both ways. For a phone: copied text goes to it by itself; from it, tap "Send clipboard" in the app |
| `files` | `files-receive`, `files-send` | both | send it files and links, and receive them |
| `control` | `kvm-send` | computers | use this mouse and keyboard on it |
| `be-controlled` | `kvm-receive` | computers | let it control the mouse and keyboard **here** |
| `notifications` | `notifications-receive` | phones | show its notifications here |

- Later words: `drag` (07c) and `swap-control` (21h), both for computers, and `clipboard-receive` and `clipboard-send`, one way each
  (23e). Today's table is `WORDS` in `features.rs`.
- A word gives all its features that are built in and not locked. If none is left, it is an error with the reason.
- The ID of one feature works too: `deskweave deny MacBook clipboard-images` leaves the text. If a word and an ID are
  the same (`clipboard`), the word counts. Allowing a feature also allows what it needs.
- `kvm-send` and `kvm-receive` stay the IDs, in files, policies and the protocol, and are still accepted. What we print
  for people are the words. Each answer also says in a sentence what the device may do now.
- A later feature gets its own row. 08c (sending this computer's notifications) must never join `notifications`: a
  word that somebody allowed must not start to mean more.

## 05c: the choice

### Commands

```
deskweave allow <device> <word>...     Let a device use a feature
deskweave deny <device> <word>...      Take it away
```

`<device>` as in all other commands. A device that is offline can be changed too. One that is not paired: `not
paired`. If one word is unknown, nothing changes, and the words are listed. Without a word, `allow` lists the choices
(05d; in 05c it is an error with the words). In the control protocol: `{"id": 1, "cmd": "allow", "args": {"id":
"<device ID>", "features": ["clipboard", "files"]}}`. `deny` is the same. Both answer with the entry of the device in
`devices`, and a `warning` as `feature` does. `feature` and `features` stay. These older ways to turn something on or
off go away, in the CLI and in the protocol; the CLI names the new command (and if an older daemon answers `unknown
command`, it adds "restart deskweaved"): `clipboard on|off`, `clipboard images
on|off`, `kvm receive|send on|off`, `notifications receive on|off`. The rest of these commands stays (status, `kvm
place`, `files folder`, `reply`). `kvm place` works also before `control` is allowed and then says how to allow it.
The place is kept when it is denied.

`accept` ends with: `MacBook is paired. It may do nothing yet. To allow something: deskweave allow <id> clipboard
files`. If the pairing itself could not be saved (`SaveTrust` only warns today, and `devices` says "paired"), `allow`
says that, not `not paired`.

The new link ends the rest of a selection of files that is on its way. If a transfer with this device is running, the
answer of `allow` and `deny` says so.

The emergency keys (Ctrl+Alt+Super+Esc) take `control` from every device, as they turn it off today. The log names
these devices and the command that allows it again.

### Where it is saved

In the device's file `trusted/<id>.json` (`0600`, written as a whole), so that unpairing removes it and pairing again
starts with nothing: `"allow": ["clipboard", "clipboard-images", "kvm-send"]`.

- Not a list: nothing is allowed, and the pairing stays (as `lastAddress`). An ID that this version does not know is
  kept and ignored.
- `TrustStore::set_allowed(&mut self, id, ids, on)`: `allow` saves first (as `save` does), and if that fails, nothing
  changes. `deny` changes the memory first and works also if it cannot be saved, with the warning of today ("it will be
  on again after a restart").

**Existing installs.** Until now one switch in `config.json` counted for all devices (`clipboard.sync`,
`clipboard.images`, `files.receive`, `files.send`, `kvm.receive`, `kvm.send`, `notifications.receive`). Once at start,
before the first link, each paired device whose file has **no** `allow` gets all that is on there, except `kvm-*` for
phones and tablets, which does nothing for them today. (Not "what fits": KDE Connect on a computer sends notifications
too, and they are shown today.) The **saved** switches count (`Features::stored`), not what a policy leaves of them:
else a lock that is lifted later would have cost the choice. The switches are saved as off only when every device file
was saved; else the next start tries again. So what works today still works, and nothing else is turned on. The new
program always writes `allow`, also an empty one, so a choice that somebody made is never changed by this. No version
number is needed, and a stop half-way is harmless.

| Case | What happens |
|---|---|
| An older program after a newer one | It finds its switches off: nothing is shared with the wrong device. It may drop `allow` when it saves a file. |
| The newer one again | What was dropped is off. If the older one had something turned on, the devices without `allow` get it. |
| A device file cannot be saved | A warning. That device keeps its choice in memory, `config.json` stays, and the next start does the rest. |
| `config.json` cannot be saved | A warning. Harmless: all devices have their `allow` now. |
| A switch is on, but no device is paired | It is turned off, with a line in the log. |

### One gate

`Features` (the table, the policy) goes into an `Rc` that the registry has too. The whole rule is one function,
`Features::allows(&self, device: &TrustedDevice, id: &str) -> bool`: built, not locked, allowed, and so is what it
needs. `Registry::allows(device_id, id)` adds "paired" (there is a trust record), and `Registry::may_send(device_id,
type)` asks it for a packet type. `Features::config(&self, trust: &TrustStore)` works out what has to run; `serve` in
`daemon.rs` calls it after the trust records were read, then every change does. Everything else asks these:

| Way | Where it is checked |
|---|---|
| A packet comes in | `handle_packet`, in the one arm that today looks at `incoming_types`: the type must be in `incoming` of a feature that this device may use. The fixed list `incoming_types` goes away. |
| A packet goes out | **The task of the link, right before it writes.** `LinkMsg::Send` carries the `Packet` instead of its bytes, and the task drops a type for which `may_send` says no (not in `outgoing` of an allowed feature). `identity`, `pair` and `ping` always pass. |
| An answer to the user is right | `send_to_peer_if_capable`, `send_to_capable_peers`, `capable_peers`, `peer_accepts_packet`, `has_connected_clipboard_peer` and `Files::target` share one helper on `may_send`: paired, linked, the peer lists the type, and allowed. So nobody hears "sent" for something that was dropped. |
| The UDP lane for the mouse | It passes both. So a device gets lane keys only if it may use `kvm-receive` or `kvm-send` (`add_link` gives `PeerReady` only then), and a session starts only with `deskweave.kvm.enter`, which is checked above. **The lane does not ask for each datagram; it ends with the link.** So a change closes the link first (below). |
| A shared text or link goes to the clipboard | It comes as `kdeconnect.share.request`, so `files` alone would let it through. `put_on_clipboard(device, text)` asks `allows(device, "clipboard")`. `files text` shows it anyway. |
| An image that was offered waits in the queue of the clipboard | `ClipboardEvent::IncomingFile` asks `allows` once more before the fetch. |
| Which edges and menus there are | `Features::config` fills the switches in `Config` (on for at least one device) and leaves out the neighbours that are not allowed. An edge opens only if the other side lists `deskweave.kvm.enter` (new in `KvmEvent::PeerReady`); else each push at it would hold the pointer for a second (`ACCEPT_WAIT`). "Send to" menus list only devices with `files-send`. |

A feature that is added later cannot forget the check: a packet type that is not in the table goes neither in nor out.

`SaveTrust` gets shorter: a device that was just paired may do nothing, so no module hears of it, and
`ActiveLink.lane_keys` (kept today until the pairing) goes away.

### A change, step by step

`set_allowed(app, devices, ids, on)` in `daemon.rs`, under the same lock as `change_section`:

1. Save, and change the choice in memory. From here on the gate is closed (or open).
2. Tell the modules what this device lost (the table): events in their queues, and `notifications.forget`. Neither
   waits.
3. If the device is connected and its lists differ from **those this link was sent**: close the link (`remove_link`,
   and a new `LinkMsg::Close`, because a running file transfer holds a sender too). This comes before step 4, which
   can wait for seconds (`SHUTDOWN_WAIT`, `RELEASE_WAIT`): until the link ends, a mouse on the lane still works.
4. `apply` the modules whose switch in `Features::config` has changed or that lost something. Turning off waits as
   today.
5. `CALL_AGAIN_AFTER` (1.1 s) after the close, and not before step 4 is done, a one-shot task looks at the device:
   - Linked with other lists than it should have now: close that link and do step 5 again.
   - Linked with the right ones: do nothing.
   - Not linked: announce once, **only to the address of the link that was closed**, port 1716. If
     `discovery_targets_override` is set (tests), to those targets, as `current_targets` does. Only if the link was
     not IPv4 (our UDP socket is), announce as `refresh` does. If neither step 3
     nor this step has closed a link, do nothing.

   The other side does this step too, 2.2 s after a paired device has ended its link: if a firewall there stops our
   announcement, only it can make the link. Not after a timeout, as the device may be in another network by then.

   Not as `refresh` for all: a phone that hears an announcement calls back even if it is linked, so every other phone
   would get a new link too.

| Running thing | When it is taken away |
|---|---|
| A file that is received or sent | ends with "no longer allowed"; a partial file is deleted (`FilesEvent::Unpaired` becomes `NotAllowed`, for each direction) |
| "Send to" entries | rewritten by the same event |
| Clipboard images on their way | (in step 4) all image transfers end, also those of other devices and also if another device keeps `clipboard` (`transfers.stop()`); one copies again. `apply` does not do this while another device keeps images, so `set_allowed` calls it, only if this device lost `clipboard-images` |
| Notifications, pop-ups, icons | `notifications.forget(device)`, as at unpairing |
| Mouse session, either direction | ends with the link: keys released, pointer home |

The 1.1 s are one sleep in a one-shot task, not a timer that repeats. They are needed: see the two lines on the 300 ms
and the 1 s above. The command does not wait for the new link.

**A change while a link is starting.** `run_after_tls` sends our lists and then waits up to a second
(`IDENTITY_TIMEOUT`) for the other identity, so step 3 finds no link to close. **Step 5 therefore also runs if step 3
found no link**; 1.1 s later the link is there or has failed. `LinkMeta` and `ActiveLink` remember the lists that were
sent. Until then the gate decides. `add_link` does not do this: the registry has no UDP socket and no targets; they are
in `AppState`. Unpairing forgets the remembered lists, so a device that is paired again on the same link gets a new link
with the first `allow`.

Unpairing changes what runs, too. The task `save_emergencies` becomes `follow_changes`: it waits for the emergency
keys or for a `Notify` of the registry (`RemoveTrust`), and applies the settings. No new task.

### What we announce

| To whom | Lists |
|---|---|
| not paired | only `kdeconnect.ping`, since issue #121 `deskweave.colour`, and since plan 23 `deskweave.number`. Before 05c a stranger in the network learned every feature we have. |
| paired | `kdeconnect.ping` and the types of what this device may use |

`run_after_tls` works them out for each link, from the certificate of the TLS connection: only the certificate in the
trust record counts. `LinkContext.capabilities` goes away. The lists are only in the identity inside TLS (`packet.rs`
146-170), never in broadcasts.

So a phone whose notifications are not allowed no longer sends them (`docs/features.md` has to excuse that today), and
each computer sees what the other one allows.

### What the user sees

- `send` to a device that may not: `MacBook may not get files. To allow it, type: deskweave allow MacBook files`.
- `reply`, `action`, `dismiss`: the notifications of this device are gone, so "there is no notification 3".
- The note "images are off here" in the clipboard status goes: the other computer now sees that we do not take them,
  and offers none. The note "did not fetch the last image" keeps its sentence on the firewall and loses the one on
  `feature on clipboard-images`.

## 05d: what is offered

- **After pairing**, `accept` prints the choices that fit; `deskweave allow <device>` prints them again at any time.
  `pair` ends before the other side has accepted, so it names that command.

```
MacBook is paired. It may do nothing yet. Choose:
  deskweave allow MacBook clipboard     share copied text and images, both ways
  deskweave allow MacBook files         send it files and links, and receive them
  deskweave allow MacBook control       use this mouse and keyboard on it
  deskweave allow MacBook be-controlled let it control the mouse and keyboard here
Several at once: deskweave allow MacBook clipboard files
```

- A name comes from the other device, and people paste these lines. So the name is printed in a command only if it
  consists of letters, digits, `-` and `_`, starts with a letter or digit (not `--help`), and no other paired device has
  it; else the first 8 characters of the ID, as `devices` does today. 05c prints the ID always.
- `allow` answers `MacBook may now:` with the sentences, `deny` with `MacBook may no longer:`. After `control`
  without a place it adds the `kvm place` command. If the other computer does not list the feature, it adds: `MacBook
  does not allow this yet. Allow it there too.` (from the lists of the link before it closes).
- `devices` prints one more line for a paired device: `may: clipboard, control` or `may: nothing yet`.
- `features` prints one line for each word: `clipboard  MacBook, Kitchen laptop`, `control  MacBook`, `files  off`. An
  ID comes only where the parts of a word differ: `clipboard  MacBook (without clipboard-images)`. What fits no paired
  device and is allowed for none is hidden, and the last line names it: `Fits none of your devices: notifications`.
  The JSON keeps the IDs.
- `--help` cannot know the devices, so its lines for the phone move to the end, under "With a phone".

### For the window (06)

`features` gets the table, so that the window has no list of its own:

```json
{ "features": [{ "id": "clipboard", "state": "on", "devices": ["<id>"], "needs": [] }],
  "choices": [{ "word": "clipboard", "text": "share copied text and images, both ways",
                "features": ["clipboard", "clipboard-images"] }] }
```

An entry of `devices` gets, if it is paired, `"offers": ["clipboard", "files"]` (words, what fits first and then what
is allowed though it does not fit) and `"features": {"clipboard": "on", "kvm-send": "locked"}` (each ID with one of
`on`, `off`, `needs`, `locked`, `not-built`). The old field `on` in `features` stays: true if a device has it. The
window turns a choice with `allow` and `deny`.

The design of the window is chosen: one block for each device. What it needs, and where it comes from:

| In the window | Source |
|---|---|
| name, kind, connected or not | `devices`, there today. "Asleep" is a guess: we only know that it is not connected. |
| what it may do, and what is offered | `devices` (05d) |
| where it stands (left, right, above, below) | `kvm` status and `kvm place`, there today |
| last file with its time, progress of a transfer | `files` (`transfers`: `name`, `at`, `bytes`, `bytesDone`), there today. The list is in memory: after a restart of the daemon there is no last file. |
| what was copied last | **new, in 06**: not the text itself, only "Text" or "Image, 800 by 600", from which device and when, with a button to show it. Text from another device has no mark for passwords, so we cannot know what must stay hidden. |
| forget a device | `unpair`, there today |
| hear of changes without asking again and again | for 06 |

## Security

- **Less is given by default:** a new device can do nothing but ping. Today, pairing gives it all that is on.
- **A device that lies about its kind** is offered other words, and gets nothing by it. It cannot see or change its
  choice.
- **A paired but malicious device** can still send any packet: not allowed means dropped with a `debug` line that has
  the type and the device ID, never the content.
- A device that was unpaired and is paired again on the same link starts with nothing: the record is new.
- After `deny`, nothing more comes in on the lane once the link is closed, and that is before anything is waited for.
- Any program of the same user can call `allow` on the control socket, as it can turn on features today.

## TwinDesk tests

| File | Status |
|---|---|
| `consent.test.js` | **ported** (05c): two devices with different choices for each direction; `any`; an unknown feature is never on; a change saves once. n/a: the selected device, `pair.sync` to the other side. |
| `sidebar-model.js` | **ported** (05d), only the kinds: for a phone, for a computer, for both; a tablet counts as a phone. n/a: tiles and pages (06). |
| `modules.js` | **ported** (05c): unknown and double IDs in a saved list, off and on again. n/a: pages, scripts, restart. |
| `lazy-features.js` (as a rule) | **ported** (05c): denied for the last device, everything closes. |
| `peer-kvm-auth.js` | **ported** (05c): only an allowed, connected device opens an edge. |

## Tests

- **`nothing_passes_that_is_not_allowed`** (unit, `devices.rs`): loops over the whole table, so a new feature is in it
  without a new line. For each feature and each of its types, in both directions: a paired device with everything
  except this feature gets nothing through (no event in any module, nothing written), and a device with only this
  feature and its needs does. For what goes out it asks `may_send`; one more test does it over a real link, as the check
  is in the task of the link. It fails if a row has no packet type at all, except `mdns`.
- **A text shared by a device with `files` but without `clipboard`** does not reach the clipboard, also while another
  device has `clipboard`. The loop cannot see this one.
- Integration, `tests/allow.rs`, with the test peer: before pairing only ping is listed; after `allow` the link ends,
  the next one has the right lists, and the feature works; after `deny` it does not. Two peers with different choices
  at once.
- Taken away while running: a file half-way (partial file gone), a held key (released), a pop-up and its icon (gone),
  the menu entry.
- The lane: a device without a `kvm` right gets no answer to a ping on the UDP lane while another device may use it,
  also right after `deny`. An edge to a computer that does not list `deskweave.kvm.enter` stays closed.
- Costs nothing: after the last `deny`, and after unpairing the last allowed device, no lane socket, no clipboard
  backend.
- Old settings: each row of the table of old and new programs; a phone does not get `kvm-receive`; a device with an
  empty `allow` gets nothing; a damaged `allow` costs the choice, not the pairing; a computer keeps `notifications`; a
  device file that cannot be saved leaves `config.json` alone; a locked feature is taken over and works when the lock is
  gone.
- A change while the new link is starting: wait until the device is linked again; that link has the new lists. The same after unpairing and pairing
  on one link.
- After `allow` for one device, another one keeps its link.
- Policy: a locked feature cannot be allowed, can be denied, and is in no list.
- CLI (05d): a name with a backtick or `|`, the name `--help` and a name that two devices have are never in a printed
  command; no phone, no phone word in `features` and
  after pairing.
- With the emulator (`interop-android.sh`): `allow` instead of `feature on`; the app offers to send files only after
  it, without a new pairing, and no longer after `deny`. With `kdeconnectd` the same for the clipboard.
- **Existing tests** turn features on by command after the start, most of them before they pair. `DaemonGuard` gets a
  list of words, `allow`; those calls become entries in it. `connect_and_pair_as` pairs, allows these words over the
  socket, and connects again with the same certificate until it is accepted (at most one call in 500 ms counts,
  `incoming_id_limiter`). `clipboard` and `kvm_capture` pair in their own way and do the same in their own helper.
- Tests of the switches themselves (`features.rs`, `minimal.rs`, parts of `clipboard.rs`, `files.rs`, `kvm.rs`,
  `notifications.rs`) are rewritten for `allow` and `deny`. The PR lists which, so that no check disappears unseen.

## Budgets

Existing limits stay: one thread, idle memory and CPU as now. The sizes are guesses.

| PR | Program | Code without tests |
|---|---|---|
| 05c | under 30 KiB more | about 470 lines new, 190 away |
| 05d | under 15 KiB more | about 170 new, 40 away |

`scripts/budget.sh` measures "on" without a paired device; then nothing would run any more, and the row would be a
lie. It has to write a trust record with `allow` (with the certificate of a second daemon, as it starts one for
`kvm`). New row: allowed for a device that is away, with the limits that the feature has today.

## Files

- **05c:** `features.rs`, `trust.rs`, `devices.rs`, `link.rs`, `daemon.rs`, `bin/deskweave.rs`,
  `clipboard/controller.rs`, `files/mod.rs`, `files/send.rs`, `notify/mod.rs`, `payload.rs`, `kvm/sending.rs`,
  `kvm/mod.rs` (the last three only for `LinkMsg::Send`); new `tests/allow.rs`, the helpers in `tests/common/`, the
  tests that turn features on; `scripts/budget.sh`, `interop-android.sh`, `interop-kdeconnect.sh`,
  `clipboard-desktop-test.sh`. Documents: `docs/architecture.md` section 5 (the layers), `docs/protocol.md` (the
  lists), `docs/features.md` (all of it, with: "A link or text that a device shares is copied to your clipboard only if
  this device may use `clipboard`"), `AGENTS.md` (the rule on the runtime switch).
- **05d:** `features.rs`, `devices.rs`, `bin/deskweave.rs`, `tests/allow.rs`, `tests/features.rs`, `docs/features.md`.
- `scripts/progress.py` needs no change: it reads every `###` entry with its number, in the order of the file, so also
  `08c` and `08d` at the end, and the titles `05c:` and `05d:` fit it.

08c and 08d stay as they are. When their turn comes, "switched on" in them means "allowed for this device", each of
their features gets a row in the table of words, and the lists are no longer "listed also while it is off".

## Known limits

- After each change the device is away for one to two seconds. The mouse comes home, and if several files are being
  sent to it, the next one fails with "not connected".
- If a phone sleeps through the close, its new connection can replace the old one: it has the new lists, but shows the
  old buttons. `refresh` does not help, as it replaces the link too; Wi-Fi off and on at the phone does. Nothing gets
  past the gate meanwhile. In the hands-on test: `deny` while the screen is off.
- The app has one plugin for sharing. With only one of `files-receive` and `files-send` its button is there anyway,
  but what it sends goes nowhere. The word `files` gives both.
- After unpairing, the other side keeps the old lists until the next link. The gate is closed at once.

## Questions for the owner

All three are decided. 1 and 2: as recommended, and `deskweave pause` came with 06a. 3: 09 and 10 come after 11 and 15, see the
[roadmap](00-roadmap.md).

1. **No switch for the whole computer any more?** The price: after `feature off` or the emergency keys, each device has
   to be allowed again, and only the log remembers which ones had it. Recommendation: yes, one choice in one place; a
   "pause" can come with the tray.
2. **`control` and `be-controlled` as the words to type?** Until now they are `kvm-send` and `kvm-receive`, where one
   has to think about the direction. The old ones still work. Recommendation: yes; it is cheap now and not later.
3. **Do messages and calls (09) and the phone's screen (10) also wait until the parts for computers (11 to 14) are
   done?** They are the deepest phone parts. The roadmap has them before 11 for now. Recommendation: yes, move them
   behind 14. 05c does not depend on it.

## Read, not tried

- That the app loads its plugins again after the link was closed for 1.1 s, that its open page then shows the other
  buttons, and that it pairs well while our lists have only ping.
- That a phone with its screen off comes back after one announcement to its address. It does after a restart (02b, #33).
- That KDE Connect on a computer, like the phone, calls back when it is announced to while it is linked.
- That closing a link never makes the portal on GNOME or KDE ask again: the capture stays open without a link (04b).
