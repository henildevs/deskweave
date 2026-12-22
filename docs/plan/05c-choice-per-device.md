# 05c: A choice for each device

Revision 1. Nothing here is built or tried yet; what was only read is marked at the end. Fits the code with 08b
(pop-ups) in it.

## Goal

Each paired device gets its own choice of features, and nobody meets a feature that fits none of their devices. A user
with one MacBook and one phone who wants to share the clipboard only with the MacBook types one line on each of the
two computers: `deskweave allow MacBook clipboard` (there with the name of the other one).

Two PRs, each useful alone:

| PR | Content |
|---|---|
| **05c** | the choice for each device: saved, checked in one place, told to the other device; `allow` and `deny` |
| **05d** | what is offered: only what fits the device, in `pair`, `devices` and `features`, and the data for the window (06) |

### Left out

| Candidate | Why |
|---|---|
| A switch for the whole computer beside the one for each device | Two switches for one thing: "allowed, but off" is a riddle. See decision 1. |
| Setting the other computer's choice from here, as TwinDesk does | A paired device could then give itself rights. Each computer decides for itself. |
| A new packet for "my choice has changed" | The phone would not know it. A new connection works with every KDE Connect program. |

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
   `mdns` keeps its switch, as it belongs to no device.
2. **Taking away everywhere** stays possible: `deskweave feature off clipboard` takes it from every device. `feature
   on clipboard` changes nothing and says which command to use, because it would have to guess the device.
3. **What a device may do is fixed for as long as a link lives.** A change closes the link, and a new one starts by
   itself. So the phone reads the new lists, held keys are released, the mouse goes home, and all of that is the code
   that runs today when a link is lost. No second way to stop things.
4. **The kind of a device decides only what is offered first.** `phone` and `tablet` are phones, `desktop` and
   `laptop` are computers. For any other word (`tv`, `unknown`, nonsense) everything is offered. `allow` never looks
   at the kind, and the gate does not either.

## The words

| Word | Features | Offered for | What we print |
|---|---|---|---|
| `clipboard` | `clipboard`, `clipboard-images` | both | share copied text and images, both ways |
| `files` | `files-receive`, `files-send` | both | send it files and links, and receive them |
| `kvm-send` | `kvm-send` | computers | use this mouse and keyboard on it |
| `kvm-receive` | `kvm-receive` | computers | let it control the mouse and keyboard **here** |
| `notifications` | `notifications-receive` | phones | show its notifications here |

- A word gives all its features that are built in and not locked. If none is left, it is an error with the reason.
- The ID of one feature works too: `deskweave deny MacBook clipboard-images` leaves the text. If a word and an ID are
  the same (`clipboard`), the word counts. Allowing a feature also allows what it needs.
- **Direction:** the IDs are seen from this computer. "Allow MacBook `kvm-receive`" could be read the wrong way round,
  so each answer says in a sentence what the device may do now.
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
off go away, in the CLI and in the protocol; the CLI names the new command: `clipboard on|off`, `clipboard images
on|off`, `kvm receive|send on|off`, `notifications receive on|off`. The rest of these commands stays (status, `kvm
place`, `files folder`, `reply`). `kvm place` works also before `kvm-send` is allowed and then says how to allow it.
The place is kept when it is denied.

The emergency keys (Ctrl+Alt+Super+Esc) take `kvm-send` from every device, as they turn it off today.

### Where it is saved

In the device's file `trusted/<id>.json` (`0600`, written as a whole), so that unpairing removes it and pairing again
starts with nothing: `"allow": ["clipboard", "clipboard-images", "kvm-send"]`.

- Not a list: nothing is allowed, and the pairing stays (as `lastAddress`). An ID that this version does not know is
  kept and ignored.
- `allow` saves first; if that fails, nothing changes. `deny` works also if it cannot be saved, with the warning of
  today ("it will be on again after a restart").

**Existing installs.** Until now one switch in `config.json` counted for all devices (`clipboard.sync`,
`clipboard.images`, `files.receive`, `files.send`, `kvm.receive`, `kvm.send`, `notifications.receive`). Once at start,
before the first link, each paired device whose file has **no** `allow` gets the features that are on there and fit
it. Then these switches are saved as off. So what works today still works, and nothing else is turned on; a phone does
not get `kvm-receive`, which does nothing for it today. The new program always writes `allow`, also an empty one, so a
choice that somebody made is never changed by this. No version number is needed, and a stop half-way is harmless.

| Case | What happens |
|---|---|
| An older program after a newer one | It finds its switches off: nothing is shared with the wrong device. It may drop `allow` when it saves a file. |
| The newer one again | What was dropped is off. If the older one had something turned on, the devices without `allow` get it. |
| `config.json` cannot be saved | A warning. Harmless: all devices have their `allow` now. |
| A switch is on, but no device is paired | It is turned off, with a line in the log. |

### One gate

`Features` (the table, the policy) goes into an `Rc` that the registry has too. The whole rule is one function,
`Features::allows(&self, device: &TrustedDevice, id: &str) -> bool`: built, not locked, allowed, and so is what it
needs. `Registry::allows(device_id, id)` adds "paired" (there is a trust record). Everything else asks these two:

| Way | Where it is checked |
|---|---|
| A packet comes in | `handle_packet`, in the one arm that today looks at `incoming_types`: the type must be in `incoming` of a feature that this device may use. The fixed list `incoming_types` goes away. |
| A packet goes out | **The task of the link, right before it writes.** `LinkMsg::Send` carries the `Packet` instead of its bytes, and the task drops a type that is not in `outgoing` of an allowed feature. `identity`, `pair` and `ping` always pass. |
| An answer to the user is right | `send_to_peer_if_capable`, `send_to_capable_peers`, `capable_peers`, `peer_accepts_packet`, `has_connected_clipboard_peer` and `Files::target` share one helper: paired, linked, the peer lists the type, and allowed. So nobody hears "sent" for something that was dropped. |
| The UDP lane for the mouse | It passes both. So a device gets lane keys only if it may use `kvm-receive` or `kvm-send` (`add_link` gives `PeerReady` only then), and a session starts only with `deskweave.kvm.enter`, which is checked above. |
| Which edges and menus there are | `Features::config` fills the switches in `Config` (on for at least one device) and leaves out the neighbours that are not allowed. "Send to" menus list only devices with `files-send`. |

A feature that is added later cannot forget the check: a packet type that is not in the table goes neither in nor out.

`SaveTrust` gets shorter: a device that was just paired may do nothing, so no module hears of it, and
`ActiveLink.lane_keys` (kept today until the pairing) goes away.

### A change, step by step

`set_allowed(app, devices, ids, on)` in `daemon.rs`, under the same lock as `change_section`:

1. Save, and change the choice in memory. From here on the gate is closed (or open).
2. `apply` the modules whose switch in `Features::config` has changed or that lost something. Turning off waits as
   today.
3. Tell the modules that go on without a link:

| Running thing | When it is taken away |
|---|---|
| A file that is received or sent | ends with "no longer allowed"; a partial file is deleted (`FilesEvent::Unpaired` becomes `NotAllowed`, for each direction) |
| "Send to" entries | rewritten by the same event |
| Clipboard images on their way | all image transfers end, also those of other devices (`transfers.stop()`); one copies again |
| Notifications, pop-ups, icons | `notifications.forget(device)`, as at unpairing |
| Mouse session, either direction | ends with the link: keys released, pointer home |

4. If the device is connected and its lists differ from before: close the link (`remove_link`, and a new
   `LinkMsg::Close`, because a running file transfer holds a sender too). After `CALL_AGAIN_AFTER` (1.1 s) announce
   once, as `refresh` does, plus once to the address that the link had. This is what a restart does today.

The 1.1 s are one sleep in a one-shot task, not a timer that repeats. They are needed: see the two lines on the 300 ms
and the 1 s above. Of several changes in this time only the first finds a link to close; the new link starts with the
last state. The command does not wait for the new link.

Unpairing changes what runs, too. The task `save_emergencies` becomes `follow_changes`: it waits for the emergency
keys or for a `Notify` of the registry (`RemoveTrust`), and applies the settings. No new task.

### What we announce

| To whom | Lists |
|---|---|
| not paired | only `kdeconnect.ping`. Today a stranger in the network learns every feature we have. |
| paired | `kdeconnect.ping` and the types of what this device may use |

`run_after_tls` works them out for each link, from the certificate of the TLS connection: only the certificate in the
trust record counts. `LinkContext.capabilities` goes away. The lists are only in the identity inside TLS (`packet.rs`
146-170), never in broadcasts.

So a phone whose notifications are not allowed no longer sends them (`docs/features.md` has to excuse that today), and
each computer sees what the other one allows.

### What the user sees

- `send` to a device that may not: `MacBook may not get files. To allow it, type: deskweave allow MacBook files`.
- `reply`, `action`, `dismiss`: the notifications of this device are gone, so "there is no notification 3".
- The note "images are off here" in the clipboard status goes: the other computer knows, and does not offer them.

## 05d: what is offered

- **After pairing**, `accept` prints the choices that fit; `deskweave allow <device>` prints them again at any time.
  `pair` ends before the other side has accepted, so it names that command.

```
MacBook is paired. It may do nothing yet. Choose:
  deskweave allow MacBook clipboard     share copied text and images, both ways
  deskweave allow MacBook files         send it files and links, and receive them
  deskweave allow MacBook kvm-send      use this mouse and keyboard on it
  deskweave allow MacBook kvm-receive   let it control the mouse and keyboard here
Several at once: deskweave allow MacBook clipboard files
```

- A name comes from the other device, and people paste these lines. So the name is printed in a command only if it
  consists of letters, digits, `-` and `_`; else the first 8 characters of the ID, as `devices` does today.
- `allow` answers `MacBook may now:` with the sentences, `deny` with `MacBook may no longer:`. After `kvm-send`
  without a place it adds the `kvm place` command. If the other computer does not list the feature, it adds: `MacBook
  does not allow this yet. Allow it there too.` (from the lists of the link before it closes).
- `devices` prints one more line for a paired device: `may: clipboard, kvm-send` or `may: nothing yet`.
- `features` prints the devices behind each feature, and hides what fits no paired device and is allowed for none. One
  line is `clipboard  MacBook, Kitchen laptop` or `files-send  off`. If something is hidden, it ends with `More that
  fits none of your devices: deskweave features --all`.
- `--help` cannot know the devices, so its lines for the phone move to the end, under "With a phone".

### For the window (06)

`features` gets the table, so that the window has no list of its own:

```json
{ "features": [{ "id": "clipboard", "state": "on", "devices": ["<id>"], "fits": true, "needs": [] }],
  "choices": [{ "word": "clipboard", "text": "share copied text and images, both ways",
                "features": ["clipboard", "clipboard-images"] }] }
```

An entry of `devices` gets, if it is paired, `"offers": ["clipboard", "files"]` (words, what fits first and then what
is allowed though it does not fit), `"features": {"clipboard": "on", "kvm-send": "locked"}` (each ID with one of `on`,
`off`, `needs`, `locked`, `not-built`) and `"notThere": ["files-send"]` (allowed here, but not listed by the other
side; empty while offline). The old field `on` in `features` stays: true if a device has it. The window turns a choice
with `allow` and `deny`. How the window hears of changes is for 06.

## Security

- **Less is given by default:** a new device can do nothing but ping. Today, pairing gives it all that is on.
- **A device that lies about its kind** is offered other words, and gets nothing by it. It cannot see or change its
  choice.
- **A paired but malicious device** can still send any packet: not allowed means dropped with a `debug` line that has
  the type and the device ID, never the content.
- A device that was unpaired and is paired again on the same link starts with nothing: the record is new.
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
  feature and its needs does. The second half shows that the first one tests something. It fails if a row has no
  packet type at all, except `mdns`.
- Integration, `tests/allow.rs`, with the test peer: before pairing only ping is listed; after `allow` the link ends,
  the next one has the right lists, and the feature works; after `deny` it does not. Two peers with different choices
  at once.
- Taken away while running: a file half-way (partial file gone), a held key (released), a pop-up and its icon (gone),
  the menu entry.
- The lane: a device without a `kvm` right gets no answer to a ping on the UDP lane while another device may use it.
- Costs nothing: after the last `deny`, and after unpairing the last allowed device, no lane socket, no clipboard
  backend.
- Old settings: each row of the table of old and new programs; a phone does not get `kvm-receive`; a device with an
  empty `allow` gets nothing; a damaged `allow` costs the choice, not the pairing.
- Policy: a locked feature cannot be allowed, can be denied, and is in no list.
- CLI (05d): a name with a backtick or `|` is never in a printed command; no phone, no phone word in `features` and
  after pairing.
- With the emulator (`interop-android.sh`): `allow` instead of `feature on`; the app offers to send files only after
  it, without a new pairing, and no longer after `deny`. With `kdeconnectd` the same for the clipboard.
- Existing tests turn features on in `config.json`, mostly before they pair. A helper in `tests/common` writes a trust
  record with `allow` before the start; tests that need a real pairing pair, allow, and connect again.

## Budgets

Existing limits stay: one thread, idle memory and CPU as now. The sizes are guesses.

| PR | Program | Code without tests |
|---|---|---|
| 05c | under 30 KiB more | about 430 lines new, 190 away |
| 05d | under 15 KiB more | about 190 new, 40 away |

`scripts/budget.sh` measures "on" without a paired device; then nothing would run any more, and the row would be a
lie. It has to write a trust record with `allow` (with the certificate of a second daemon, as it starts one for
`kvm`). New row: allowed for a device that is away, with the limits that the feature has today.

## Files

- **05c:** `features.rs`, `trust.rs`, `devices.rs`, `link.rs`, `daemon.rs`, `bin/deskweave.rs`,
  `clipboard/controller.rs`, `files/mod.rs`, `files/send.rs`, `notify/mod.rs`, `payload.rs`, `kvm/sending.rs`,
  `kvm/mod.rs` (the last three only for `LinkMsg::Send`); new `tests/allow.rs`, the helpers in `tests/common/`, the
  tests that turn features on; `scripts/budget.sh`, `interop-android.sh`, `interop-kdeconnect.sh`,
  `clipboard-desktop-test.sh`. Documents: `docs/architecture.md` section 5 (the layers), `docs/protocol.md` (the
  lists), `docs/features.md`, `AGENTS.md` (the rule on the runtime switch).
- **05d:** `features.rs`, `devices.rs`, `bin/deskweave.rs`, `tests/allow.rs`, `tests/features.rs`, `docs/features.md`.
- `scripts/progress.py` needs no change: it reads every `###` entry with its number, in the order of the file, so also
  `08c` and `08d` at the end, and the titles `05c:` and `05d:` fit it.

08c and 08d stay as they are. When their turn comes, "switched on" in them means "allowed for this device", each of
their features gets a row in the table of words, and the lists are no longer "listed also while it is off".

## Known limits

- After each change the device is away for one to two seconds. The mouse comes home, and if several files are being
  sent to it, the next one fails with "not connected". A phone that sleeps deeply may need `deskweave refresh`.
- The app has one plugin for sharing. With only one of `files-receive` and `files-send` its button is there anyway,
  but what it sends goes nowhere. The word `files` gives both.
- After unpairing, the other side keeps the old lists until the next link. The gate is closed at once.

## Questions for the owner

1. **No switch for the whole computer any more?** `deskweave feature off clipboard` takes it from all devices, but
   then nobody remembers which ones had it. Recommendation: yes, one choice in one place; a "pause" can come with the
   tray.
2. **Are `kvm-send` and `kvm-receive` good words?** They are used everywhere now, but one has to think about the
   direction. Recommendation: keep them, as each answer says it in a sentence, and the window shows only the sentence.
3. **Do messages and calls (09) and the phone's screen (10) also wait until the parts for computers (11 to 14) are
   done?** They are the deepest phone parts. The roadmap has them before 11 for now. Recommendation: yes, move them
   behind 14.

## Read, not tried

- That the app loads its plugins again after the link was closed for 1.1 s, that its open page then shows the other
  buttons, and that it pairs well while our lists have only ping.
- That a phone with its screen off comes back after one announcement. It does after a restart (02b, #33).
- That closing a link never makes the portal on GNOME or KDE ask again: the capture stays open without a link (04b).
