# Weave Protocol Reference

## KDE Connect (protocol 8)

Weave speaks [KDE Connect protocol version 8](https://invent.kde.org/network/kdeconnect-meta/-/blob/4be26c318610e4e0c00670da031b965af78fe02e/protocol.md)
(reference implementation: [kdeconnect-kde](https://invent.kde.org/network/kdeconnect-kde/-/tree/4c418e67385710f45ef548160e7c6b1755271dd2)).
Peers announcing protocol version below 8 are ignored.

All packets are UTF-8 JSON objects terminated by `\n`:

```json
{"id": 1797865371123, "type": "kdeconnect.ping", "body": {}}
```

| Field | Type | Notes |
|---|---|---|
| `id` | integer | Milliseconds since the Unix epoch when sent |
| `type` | string | Packet type (for example `kdeconnect.identity`, `kdeconnect.pair`, `kdeconnect.ping`) |
| `body` | object | Packet-specific fields; non-object `body` is rejected |

Other top-level fields are ignored on decode, except the two of a payload (see "Payload transfers").

### Transport, ports, and TLS

| Setting | Value |
|---|---|
| UDP discovery port | `1716` (IPv4 broadcast to `255.255.255.255:1716`, `SO_REUSEADDR`, `SO_BROADCAST`, and `SO_REUSEPORT`, which Windows does not have) |
| TCP listener port | First free port in `1716–1764` on `0.0.0.0` |
| TLS library | `rustls` 0.23 with the `ring` provider (TLS 1.3 and TLS 1.2) |
| Device key / cert | ECDSA P-384, self-signed, `CN=<deviceId>, O=KDE, OU=KDE Connect`, no basic-constraints extension |
| Validity | `notBefore`: creation − 365 days; `notAfter`: creation + 3650 days; random 160-bit serial (top bit cleared) |
| TLS roles | Initiator (TCP client) acts as TLS server; acceptor (TCP server) acts as TLS client |
| Verification | Handshake signatures verified via `ring`; peer cert CN must be a valid device ID and match identity packet; paired devices pinned by full DER equality |
| TCP options | `TCP_NODELAY`; keepalive 30 s idle / 10 s interval / 3 retries; `TCP_USER_TIMEOUT` 60 s on Linux. On every system a link ends when something waits and for 60 s there was no room for more |

### Identity packets (`kdeconnect.identity`)

Device IDs match `^[a-zA-Z0-9_-]{32,38}$` (newly generated IDs are 32 lowercase hex characters).
Device names strip `"',;:.!?()[]<>`, the double quotes `U+201C` to `U+201F`, control, direction and other invisible characters,
and every mark on a letter after its second; then they truncate to 32 Unicode scalar values, and trim whitespace.

#### UDP announcement

| Body field | Type | Notes |
|---|---|---|
| `deviceId` | string | Valid device ID |
| `deviceName` | string | Sanitized name |
| `protocolVersion` | integer | `8` (missing counts as `0`) |
| `tcpPort` | integer | Listening TCP port (`1716–1764` outside test mode) |
| `callBack` | boolean | Ours, not KDE Connect's. `true` in the announcement to a device that we could not call. If the call that follows fails too, no such request goes back, or both would ask for ever. KDE Connect asks back without this field, so we ask one address at most 5 times in 10 minutes; a link with it starts the count again |

#### Plain-text connection identity

Sent by the side that opened the TCP connection, before TLS.

| Body field | Type | Notes |
|---|---|---|
| `deviceId` | string | Valid device ID |
| `deviceName` | string | Must be non-empty after sanitizing |
| `protocolVersion` | integer | `8` (missing counts as `0`) |
| `targetDeviceId` | string | Optional; included only if the device was heard from this address. The device that is called ends a call that names another one |
| `targetProtocolVersion` | integer | Optional; included together with `targetDeviceId`. Anything else than `8` ends the call. KDE Connect on Android sends it as text (`"8"`), which is accepted too |

#### Encrypted identity

Sent by both sides immediately after the TLS handshake completes.

| Body field | Type | Notes |
|---|---|---|
| `deviceId` | string | Must match certificate CN and any pre-TLS `deviceId` |
| `deviceName` | string | Must be non-empty after sanitizing |
| `deviceType` | string | Always `"desktop"` from Weave |
| `protocolVersion` | integer | Must match any pre-TLS `protocolVersion` |
| `incomingCapabilities` | array of string | `["kdeconnect.ping", "deskweave.colour", "deskweave.number", "kdeconnect.clipboard", "kdeconnect.clipboard.connect", "kdeconnect.clipboard.file", "kdeconnect.share.request", "kdeconnect.share.request.update", "deskweave.files.folder", "deskweave.files.saved", "deskweave.files.rest", "deskweave.kvm.enter", "deskweave.kvm.leave", "deskweave.kvm.events", "deskweave.kvm.move", "deskweave.kvm.lock", "deskweave.kvm.ping", "deskweave.kvm.place", "deskweave.kvm.scaled", "deskweave.kvm.lane", "deskweave.kvm.return", "deskweave.kvm.pong", "kdeconnect.notification"]` |
| `outgoingCapabilities` | array of string | `["kdeconnect.ping", "deskweave.colour", "deskweave.number", "kdeconnect.clipboard", "kdeconnect.clipboard.connect", "kdeconnect.clipboard.file", "kdeconnect.share.request", "deskweave.files.folder", "deskweave.files.saved", "deskweave.files.rest", "deskweave.kvm.lane", "deskweave.kvm.return", "deskweave.kvm.pong", "deskweave.kvm.place", "deskweave.kvm.scaled", "deskweave.kvm.enter", "deskweave.kvm.leave", "deskweave.kvm.events", "deskweave.kvm.move", "deskweave.kvm.lock", "deskweave.kvm.ping", "kdeconnect.notification.request", "kdeconnect.notification.reply", "kdeconnect.notification.action"]` |

#### Capability lists

The lists in the table are the longest ones, with every feature of a release. A build with the Cargo feature `screen` adds
`deskweave.screen.look` and `deskweave.screen.show` at the end of both. **Each device gets its own**: the
types of the features that it may use (plan 05c), if they are built in and the administrator's
policy does not lock them. `kdeconnect.ping`, `deskweave.colour` and `deskweave.number` are always there, and they are all that a
device gets which is not paired. The lists are only in the identity inside TLS, where the certificate of the peer is
known; the one before it, which anybody can read, has none.

A peer reads the lists only when a link starts. So what a device may do is fixed for as long as a
link lives: a change closes the link, and about a second later Weave announces itself to that
device to get a new one. The pause is for the Android app: a new connection within 300 ms
replaces the old one there without loading the plugins again. If there is no new link by then, Weave calls the device after about
2, 14, 38, 62 and 74 s more, until there is one. Each call is an announcement to it, and 0.3 s later a TCP connection of ours: a
firewall here may have stopped its own. The same calls follow when a paired device, or one whose yes waits for ours, ends its
link. After pairing on a link that is open,
the lists stay the same, as a device that was just paired may do nothing yet.

Lists are only a hint for the peer. Whatever it sends, a packet of a feature that it may not use is
dropped, and so is one of ours before it is written. The same holds for a payload and for the UDP
lane, which exists only for a device that may use `kvm-receive` or `kvm-send`.

### Pairing packet (`kdeconnect.pair`)

Between two computers that both know the number, it never pairs: see the next section. A device that names `deskweave.number`
in one of its two lists and asks with `pair: true` hears `pair: false`, and `pair` on the control socket is refused for it.
`pair: false` still ends a pairing. Phones and older programs pair this way, and only the command `deskweave` gives the yes.

| Body field | Type | Notes |
|---|---|---|
| `pair` | boolean | `true` to request or accept, `false` to reject, cancel, or unpair |
| `timestamp` | integer | Seconds since Unix epoch; present on pairing requests, omitted on accept/reject/unpair |

Verification code: compare both devices' `SubjectPublicKeyInfo` DER bytes lexicographically,
compute SHA-256 of `greater || lesser || decimal_ascii(timestamp)`, take the first 8 hex
characters in uppercase. These are 32 bits, as KDE Connect has it. So comparing the code stops somebody in the middle only
if they cannot find a key with the same code: a good computer may need less than a minute for that, and can prepare it.

**Our yes to our own request.** The protocol knows only one yes, that of the side that was asked. If our user has to
compare the code too (`pair` with `"confirm": true` on the control socket), the yes that comes pairs nothing here yet:

- It waits for our user for 120 s, and nothing is saved. Whatever else the device sends is dropped without an answer, as
  it believes that we are paired, and a phone sends its state at once. After our yes it may do nothing yet, and
  allowing something begins a new link, on which it sends its state again.
- Our yes sends nothing: KDE Connect takes a second `true` as the end of the pairing.
- Its yes belongs to the device ID and the certificate, not to the link. The link may end and come back, as it does when
  the user allows something there first. Our yes counts without a link too, and only for this certificate. If another
  certificate comes for this ID meanwhile, their yes is void.
- A second yes, a new request from there, or a new link changes neither the code nor the time.
- Our no, or the end of the time or of the daemon, sends `false`: at once, or when the device links again.

**Who wrongly believes that we are paired** hears `false`. A no of ours can be lost: there is no link, or it is dead and nobody has noticed
it yet, or their yes was on its way when it ended. So after each pairing or request of ours that we end, the next link of
that device (ID and certificate) starts with `false`, unless one of the two has asked anew before. If a user takes a yes
back while there is no link, and ours comes after it, we are paired alone only until the next link. If we were started anew since, it hears `false` after its first packet that only a paired device may send. KDE
Connect answers the same.

### The number (`deskweave.number.*`)

Two computers pair when the four digits that one of them shows are typed on the other one. This is the only way between two
that name `deskweave.number` in their lists. These packets are the only new ones that are taken before a pairing, and only
from a device that names it. A line of them has at most 512 bytes; a longer one reaches the check with an empty body, and
its body is never read. All values are exactly 64 small hex characters.

| Packet | Body |
|---|---|
| `deskweave.number.ready` | `state`: `looks`, `shows`, `types`, `stopped` (after the wrong ones, until "New number"), or `away` (the page is closed, or the one that hears it was put aside) |
| `deskweave.number.try` | `random`; from the one that types |
| `deskweave.number.go` | `random`, `point`; from the one that shows |
| `deskweave.number.answer` | `point`, `proof`; from the one that types |
| `deskweave.number.end` | `why`: `paired` (with `proof`), `wrong`, `busy`, `closed`, `not_saved` |

**Who takes part.** Only while the app has the page open (`number` with `do: open` on the control socket, for as long as
that connection lives). A computer tells each device that it is linked with, is not paired with, and that names the number,
its `state` when the link starts (nothing while that is `away`), whenever it changes, and when a pairing with it ends while the link lives: so it
also hears `away` then, as nothing was told to it while it was paired. All but `away` count as ready. A device that is ready is shown as
such in `devices` also while the page here is closed. After "Not this one" it hears `away`, counts as not there until the
page here closes, and is not offered again until it said `away` itself, its link ended, or the page here opened anew. When
somebody here wants it back (`back`), both ends at once, and it hears the `state` here again. No count of wrong tries changes.

**Who shows.** One that pressed "Show it here" (`show`, or `open` with `show: true`) shows the number until another one that
is ready begins to show (its `ready` changes to `shows`), or its page closes: the last press counts. If both press at the same moment, both hear
that, and the one with the greatest ID shows it.
Otherwise the one with the greatest ID of those that are ready shows it (IDs are compared as text, byte by byte), as long as none of them says `shows` or `stopped`; one
that is `stopped` still counts as the one that shows. The others type, and the person says whose number: a number is tried
with that one only.

**The number.** 0000 to 9999 from the system's random generator, each as likely. One for the whole screen, good for one try:
every try that got a `go` ends with a new one. One try at a time; a `try` while another runs hears `busy` and changes nothing
for it. A `try` for a computer that shows no number, is stopped or has its page closed hears `closed` and counts for nobody.
Every try counts from the moment `go` is sent: any end other than `paired` is a wrong one, by `end` with any reason, by
time (10 s in all), by a broken connection, or because a page was closed or the other one was put aside. After three wrong
ones no number is shown and none is taken until "New number"; for 10 minutes after such a stop each "New number" is good
for one try only. The one that types counts its own wrong ones too (after its `answer` went out), for each device on its
own: after three it says `stopped` with that one's ID and takes no `type` for it, until its page opens anew or that one goes
from `stopped` to another state than `away`. Only a pairing starts the counts anew, and for the one that types also a new link of that device; closing the
page does not. A `try` that crosses one of ours to the same device ends both as `busy`. `busy` and `closed` are told to the
person only while our `try` has had no answer yet; after our proof any end counts, and these two are told as `wrong`.

**When a pairing ends while the link lives** (it is unpaired, its saving fails, or one that believes alone hears `pair: false`),
both take part in the number again at once, on the same link. What a paired device told about its page is kept meanwhile.
An `end` with `paired` that belongs to no try, from a device that is not paired here, is answered with `pair: false`.

**The check** is CPace as draft-irtf-cfrg-cpace-21 describes it, with ristretto255 and SHA-512, in the initiator/responder
form (`transcript_ir`, not `transcript_oc`). A, the initiator, is the one that shows: its point goes first.

- PRS: the four digits as ASCII, with leading zeros (`0042`).
- CI: `lv_cat("weave number 1", SPKI of the one that shows, SPKI of the one that types)`, with the public keys of the TLS
  connection. Lengths are LEB128, as in the draft. Two equal keys end the try before it begins.
- sid: the 32 random bytes of the one that types (`try`), then those of the one that shows (`go`). Two equal ones end the
  try before it begins.
- ADa and ADb are empty.
- A scalar: 32 random bytes with the top 4 bits cleared, read little-endian (section 8.3).
- If K is the neutral element, which also covers a point that is no point or the neutral one, the try ends. So does a
  point that is the same as one's own.
- Key confirmation as in section 10.4: `mac_key = SHA-512("CPaceMac" || sid || ISK)`, and each proof is
  HMAC-SHA-256(`mac_key`, `lv_cat(own point, "")`). Proofs are compared in constant time.

The steps: `try` (random of the one that types); `go` (random and point of the one that shows); `answer` (point and proof
of the one that types); the one that shows checks the proof, saves the pairing, and only then sends `end` with `paired` and
its own proof; the one that types saves when that proof is right. If saving fails on one side, that side says `not_saved`
or `pair: false`, and the pairing ends on both. What is not expected, comes twice or in another order ends the try, and
`end` with `wrong` goes back. Packets of the number from a third device during a try change nothing for it. One `type` on
the control socket is exactly one `try`; the service never repeats it, also not after a broken connection.

Somebody in between has other TLS keys, so another CI and another secret on each side. Who does not know the number has a
chance of 1 in 10,000 for each try, and 2 in 10,000 for one that stands between both, as it has one try on each side. Each
further typing of the same number adds one guess.

**Worked example** (`cpace.rs`, `the_worked_example`; the draft's own values in appendix B.3 are checked there, too):

| | |
|---|---|
| number | `4827` |
| SPKI shows, SPKI types | the ASCII texts `SPKI shows`, `SPKI types` |
| CI | `0e7765617665206e756d62657220310a53504b492073686f77730a53504b49207479706573` |
| random of the one that types, of the one that shows | 32 bytes `11`, 32 bytes `22`; sid is both, 64 bytes |
| random for the scalars, A and B | 32 bytes `33`, 32 bytes `44` (the top 4 bits are then cleared) |
| generator g | `c0aa91f7673cd3eab6f75eb323532adc9c626e8d291a9ad67870ebab6e859856` |
| Ya (in `go`) | `283c24dafc9268104b0de01f3a2277331929796fdcb0ca7b0d8666e6f4429416` |
| Yb (in `answer`) | `32123c2c90c4a2ee92781a7b22b9f05882e820e4dc3a78abc083e539eeb04f2c` |
| K | `52ed66ca6884b4cb1303a161f98b4f4873d3ffbd4b19d10c2fdfd5045722d15b` |
| ISK | `db891260a32ffe6a951cda2c880ac8d966883acf6ff3cef4a30f8aa408f9ab24` `1086bb48567834feb7bba3ec5e6c9bd9fdcb90257f64c255743e0629808fbc6e` |
| mac_key | `532744a3961674d760583238eef1f57fa8156fa29458c0a4de43a527b4b577d6` `1838df139667146ba5c897daceeca5a601c1753ba7439d598f1743f63909c5f7` |
| proof of the one that types (in `answer`) | `5e97ba343dc1bf815a00b1e1f5fb9f52ec048200a1db72fd2c040400601a2b30` |
| proof of the one that shows (in `end`) | `e20f296724980b31e70bc6ae8b653d9ba416108d4e466e2e911f8f56a45e63cc` |

The number, the random bytes and the secrets are never logged.

### Ping packet (`kdeconnect.ping`)

Accepted only from paired devices.

| Body field | Type | Notes |
|---|---|---|
| `message` | string | Optional text (never logged) |

### Colour packet (`deskweave.colour`)

`{"colour": "plum", "picked": true}`: the colour in which every app shows the sender. Only between paired computers, over TLS.

| Body field | Type | Notes |
|---|---|---|
| `colour` | string | `slate`, `coral`, `leaf`, `sand`, `sky` or `plum`. The packet is ignored if it is anything else, and the log says only that. |
| `picked` | boolean | Whether the user picked it. Missing or anything else: `false` |
| `mac` | boolean | Whether the sender is a Mac. An older Weave does not send it, and ignores it. Then the app does not offer to swap Control and Command |

- **Sent** only to a paired device with this type in its `incomingCapabilities`: KDE Connect and an older Weave never get
  one. So the type is listed for everybody, also before pairing, because the lists are read only when a link starts. The colour itself is
  told only after pairing. So is `mac`: the identity goes to everybody who connects, and what system a computer has is no matter of theirs.
- **When:** at the start of a link, after pairing, when it changes, and as the answer to a packet that said something new. What
  was known already gets no answer, so two computers become quiet. The answer is for the one that was not paired yet when
  the first packet came, and dropped it.
- **At most 30 new colours of one device in 60 s** count, the rest is ignored without an answer. A new link does not start the time again.
- **A change does not end the link.** The name is different: it is in the identity, so a new one counts from the next start.
- **The same colour twice:** of two paired computers one gives way, see "Colours" in `docs/plan/06-window.md`.

### Setup packets (`deskweave.setup.*`)

For 10 minutes after a pairing by the number, one of the two computers may choose for both what they share (`setup.rs`). A person sits
at both then: one has just read the number, the other one has typed it.

| Type | Body | From |
|---|---|---|
| `deskweave.setup.take` | `turn`: number | the one that chooses from now on |
| `deskweave.setup.page` | `page`: `share`, `system`, `place`, `go`, `over` or `back` | the one that chooses: the other one shows the page that belongs to it |
| `deskweave.setup.choice` | `things`: list of `control`, `screen`, `clipboard`, `files`; `way`: `both`, `to` or `from` | the one that chooses |
| `deskweave.setup.is` | `way`; `on`, `locked` and `cannot`: lists of the same words; `asks`: `accessibility`, `controlled`, `controls` or empty; `refused`: boolean; `desktop`: `gnome`, `kde` or `other` | both, at the start and whenever it changes, for 20 minutes after the number, also after the end |
| `deskweave.setup.end` | `why`: `done`, `over` or `changed` | both |

**`to` is that the sender acts on the other one:** it controls it, asks to see its screen, and sends it files. These are the rights that each side
gives the other one, by the names of `docs/features.md`. `both` is `to` and `from` together.

| Thing | `to`, at the sender | `to`, at the receiver | `from`, at the sender | `from`, at the receiver |
|---|---|---|---|---|
| `control` | `kvm-send` | `kvm-receive` | `kvm-receive` | `kvm-send` |
| `screen` | `screen-show` | `screen-look` | `screen-look` | `screen-show` |
| `clipboard` | `clipboard-send` | `clipboard-receive` | `clipboard-receive` | `clipboard-send` |
| `files` | `files-send` | `files-receive` | `files-receive` | `files-send` |

With `clipboard` go the images: `clipboard-images-send` with `clipboard-send`, and `clipboard-images-receive` with `clipboard-receive`.

- **Who chooses:** first the one where the number was typed. `turn` begins with 0 there and goes up by one each time the other one takes it, so the first `take` has 1.
  A `take` with a lower turn, or one that jumps, is ignored. If both have taken it at the same turn, the greater device ID has it. A `choice` or a
  `page` from the other one is ignored.
- **After `take` comes `choice`,** always: the last one, seen from the new sender, or nothing at all if there was none. Who loses it forgets its own
  choice, which may have been on its way. Until the new one is there, nothing goes on or off, and nothing is told.
- **A choice** is the whole of it: what it does not name goes off. The receiver changes its own rights for the sender, and no others: no other device, no
  switch for all, no lock of the administrator, not "always" for the screen. The sender turns on only what is `on` there, so nothing is on at one side only.
- **`is` belongs to its `way`:** it counts only if that is the way of the last choice, seen from the other side. Before a choice it is `both`. Who gets the first `is`
  of the other one says its own again: that may have come before the other one had saved the pairing, and then nobody heard it. No choice is carried out
  while the first `is` is missing, however long that takes; it comes at the next link at the latest.
- **`locked`** is what an administrator turned off, **`cannot`** what this computer is not able to do, both for the `way`. If a way needs two rights and one of
  them is locked, the thing is locked.
- **`asks`** is what the system there still wants to know from the person: on a Mac the permission for Accessibility, on GNOME and KDE that it is `controlled`, and
  then that it `controls`. As long as its page has not been read there, that right stays off, and until the system has said yes the thing is not in `on`. `refused`: it said no. A desktop that has nothing to ask with is `cannot`, until `control` is chosen anew.
  `controls` comes when the other one lets this one in: who chooses turns its right on as soon as it reads `controls`, and then has the thing not in its own `on`, either.
  No packet makes a system ask: when `control` was not chosen in between, the page comes again.
- **The end:** "Done" on either computer (`done`), 10 minutes (`over`, each by its own clock), a right for this device that a hand changes on either
  computer, the emergency keys, or "turn everything off" (`changed`). A restart and unpairing end it without a word. "Done" waits until the last choice is done at both. A new `take` or
  `choice` that comes before that ends it at once and counts no more; the app shows then what is shared, because the last choice may be lost. What was locked or missing there for a moment does not come on again.
- **After the end** nothing goes on any more. Each side keeps what was chosen and is `on` in the last `is` of both, and takes the rest away. It then says `is` again if that
  is less, so an `is` after the end only takes away. What a hand has changed stays as the hand left it. For the other one the thing stays `on`, so it keeps its
  own right.
- A `take`, `page` or `choice` after the end, or without a number before, is answered with `end` and `over`. So is an `is` of a computer that this one has no open or ended choosing with
  (it was started again), but not while the pairing is still being saved.
- **A right that changes ends the link,** as always. At each new link both tell again what they told, in this order: `take`, `page` and `choice` from
  the one that chooses, then `is`, then `end`. Whatever was on its way when the last link ended is lost. The same once more changes nothing.
- They are in no list: only a computer that was paired by the number gets one. A packet with anything else in it is ignored as a whole. The last choice always counts.
  But at most 30 times in 60 s something goes on: then it waits for the end of that minute. What takes away never waits.

**Worked example.** The number was typed on A. B is a GNOME desktop that has not been asked yet. A chooses `files` and `control`, both ways:

| | From | Packet | Then |
|---|---|---|---|
| 1 | A, B | `is`: `both`, all lists empty, `asks` empty | the page of A shows what can be chosen |
| 2 | A | `choice`: `control`, `files`; `both` | B turns on `files-receive` and `files-send`, and the link ends |
| 3 | A, B | on each new link once more what was told: A `page`, `choice` and `is`, B `is` | nothing new |
| 4 | B | `is`: `both`, `on` `files`, `asks` `controlled`, `desktop` `gnome` | A turns on the same two, and the link ends. B shows the page before the question |
| 5 | A | `is`: `both`, `on` `files` | |
| 6 | B | the page was read: B turns on `kvm-receive`, so its desktop asks. Yes: `is` with `on` `files`, `asks` `controls` | A turns on `kvm-receive`. B shows the next page |
| 7 | B | the page was read: B turns on `kvm-send`, its desktop asks. Yes: `is` with `on` `control`, `files`, `asks` empty | A turns on `kvm-send` |
| 8 | A | `is`: `on` `control`, `files` | both show that all is on |
| 9 | A | "Done": `end`, `done` | nothing is on at one side only, so nothing changes |

If A presses "Done" after 4, `control` is on at neither side, and what B had turned on for it goes off again.

### Payload transfers

Large data that does not fit in a JSON packet uses KDE Connect's separate TLS payload channel
(confirmed in `kdeconnect-kde` @ `4c418e67385710f45ef548160e7c6b1755271dd2`:
`core/backends/lan/compositeuploadjob.cpp`, `uploadjob.cpp`, `landevicelink.cpp`,
`lanlinkprovider.cpp`, and `core/filetransferjob.cpp`).

A packet carrying a payload adds two top-level fields next to `id`, `type`, and `body`:

```json
{
  "id": 1797865371123,
  "type": "kdeconnect.clipboard.file",
  "body": {"filename": "1797865371123.png"},
  "payloadSize": 98,
  "payloadTransferInfo": {"port": 1739}
}
```

| Detail | Value / Behaviour |
|---|---|
| Ports | Sender binds IPv4 `0.0.0.0` on the first free TCP port in `1739–1764` (`MIN_PORT`/`MAX_PORT` in `compositeuploadjob.h`) |
| TLS roles | **Sender is TLS server** (`startServerEncryption()` in `compositeuploadjob.cpp`); **receiver is TLS client** (`connectToHostEncrypted()` in `landevicelink.cpp`) |
| Peer authentication | Both sides require mutual TLS with the paired certificate (`VerifyPeer` in `lanlinkprovider.cpp`). Weave additionally verifies handshake signatures via `ring` and requires the payload certificate to match the **control link's certificate byte for byte**. |
| Source IP check | Weave accepts only a connection from the control link's peer IP (connections from other IPs are closed and logged at `debug`). If the link is replaced while a file or folder waits to be fetched, the address of the new link counts, too. The certificate is checked in any case. |
| Size handling | Sender writes exactly `payloadSize` bytes, flushes, shuts down, and closes the listener. The receiver of a clipboard image or an icon refuses missing, zero, negative, or oversized `payloadSize` before connecting; errors if the stream ends short; stops reading at `payloadSize` and closes if extra bytes are sent. Files have rules of their own, see "Share packets". |
| Timeouts | `30 s` waiting for receiver to connect (confirmed in `CompositeUploadJob`, `m_timeout.setInterval(30000)`); `5 s` TCP connect and TLS handshake; `30 s` overall read/write limit for a clipboard image, `30 s` of silence for a file. |
| Concurrency | At most `4` open clipboard images per daemon; a fifth waits for a place, unless something newer is copied. Fetching: one image per device, and a new one ends the fetch of the last. Files: one at a time per device. |

### Clipboard packets

Accepted only from paired devices. Ignored from a device that may not use `clipboard-receive` (the default).
Clipboard text, image bytes, and file names are **never** logged; `debug` logs record only
byte counts and device IDs.

`kdeconnect.clipboard` and `kdeconnect.clipboard.connect` belong to `clipboard-receive` when they come in and to `clipboard-send` when they
go out, `kdeconnect.clipboard.file` to `clipboard-images-receive` and `clipboard-images-send`. So a device that shares the clipboard only one way
finds these types in only one of our two lists. See "Capability lists".

#### `kdeconnect.clipboard`

Sent on each local clipboard change to the devices that may use `clipboard-send`.

| Body field | Type | Notes |
|---|---|---|
| `content` | string | UTF-8 text, up to `262 144` bytes; longer text is not sent |

#### `kdeconnect.clipboard.connect`

Sent once per newly connected or newly paired capable peer that may use `clipboard-send`, if a last text is set.
Not if an image was sent or received after that text and the peer takes images (`clipboard-images-send`): the older text could
replace the image there. The image itself is not sent again.
(Note: the upstream KDE Connect `protocol.md` example mistakenly writes `"type": "kdeconnect.clipboard"`;
the real packet type on the wire is `kdeconnect.clipboard.connect`.)

| Body field | Type | Notes |
|---|---|---|
| `content` | string | UTF-8 text |
| `timestamp` | integer | Milliseconds since the Unix epoch of the last local change; ignored on receive when `0` or older than our last local change |

A text that was copied here while no device had `clipboard-send` is not sent later, when one gets it.

#### `kdeconnect.clipboard.file`

Used for clipboard images (up to `"maxImageMB": 10` in `config.json`). In `kdeconnect-kde` (`plugins/clipboard/clipboardplugin.cpp`), the packet is
sent only when the peer lists `kdeconnect.clipboard.file` in `incomingCapabilities`, images are
encoded as PNG (`CLIPBOARD_IMAGE_EXTENSION` is `".PNG"`), the default `maxClipboardFileSizeMB` is
`50`, and received files are saved to a temporary folder and placed on the clipboard as a file
URL (`text/uri-list`).

| Body field | Type | Notes |
|---|---|---|
| `filename` | string | Weave sends `"<milliseconds>.png"`. On receive, Weave checks the extension is `.png` (case-insensitive) and ignores all other filenames without fetching. |

Weave rules for images:
- Text wins when a clipboard offers both text and image targets.
- PNG bytes are passed through unchanged; on macOS, `public.tiff` is converted to PNG via AppKit `NSBitmapImageRep` when no `public.png` or string type is present.
  On Windows the format `PNG` is passed through, and without it the bitmap (`CF_DIBV5`) is converted, up to 40 million pixels. What
  comes in is offered as `PNG` and, up to the same size, as a bitmap.
- On Windows a line of text ends with `\r\n`. It is sent with `\n`, and written with `\r\n` whatever came in.
- Incoming payloads must start with the 8-byte PNG signature `89 50 4E 47 0D 0A 1A 0A`.
- Loop prevention tracks the SHA-256 of the last image sent or received. It counts only until the next text.
- A clipboard manager may take over a copied image and offer the same picture with other bytes. So a
  copied image is sent 300 ms after it appeared (on Linux and Windows), and only the newest one. An image as wide and high
  as the one that a device sent less than 2 s ago is not sent back.
- An image that is still being fetched when a text comes from a device, something copied here is sent, or another image is
  offered, is dropped: what is newer stays.
- From a device that may not use `clipboard-images-receive`, `kdeconnect.clipboard.file` packets are ignored
  without fetching. On the sender, `deskweave clipboard` says after 30 s that the image was not
  fetched.

#### Concealed items and loop prevention

- Weave remembers the last text sent or received; a local change equal to it is not sent (preventing echo loops),
  and an incoming one is not applied. After an image the same text counts as new, except in `kdeconnect.clipboard.connect`
  (Weave 0.1.0 sends its last text there also after an image), and except for a local change less than 2 s after a device
  sent that text, if nothing else was copied here since: this is our own write, reported late.
- Empty text is not sent.
- Concealed items are skipped by default (`"clipboard": {"sendConcealed": false, "maxImageMB": 10}` in `config.json`):
  - Linux (X11 and Wayland): `x-kde-passwordManagerHint` with value `secret`.
  - macOS: `org.nspasteboard.ConcealedType`, `org.nspasteboard.TransientType`, or `org.nspasteboard.AutoGeneratedType`. Items carrying `com.apple.is-remote-clipboard` (Universal Clipboard) are always skipped.
  - Windows: `ExcludeClipboardContentFromMonitorProcessing` or `Clipboard Viewer Ignore` with any value, `CanIncludeInClipboardHistory` or `CanUploadToCloudClipboard` with 0. A mark that cannot be read counts, too.
- What a device sends is written on Windows with `CanUploadToCloudClipboard` = 0, so that Windows does not send it on.

#### Phone clipboard

On Android 10+ the stock KDE Connect app applies incoming clipboard text automatically, but
Android restricts background clipboard reads: outgoing text from the phone requires using the
app's "Send clipboard" action, or granting the permission below for automatic sending:

```sh
adb shell pm grant org.kde.kdeconnect_tp android.permission.READ_LOGS
```

### Share packets (`kdeconnect.share.request`)

Received from a device that may use `files-receive`, sent to one that may use `files-send`. What counts in a received one,
in this order: a payload or `filename`, then `text`, then `url`. Nothing is ever opened; `open` is
ignored.

| Field | Meaning |
|---|---|
| `filename` | made harmless before use: one path component, at most 240 bytes, not hidden |
| `lastModified` | time of the file in ms |
| `numberOfFiles`, `totalPayloadSize` | how many files, and how many bytes, are sent together |
| `again` | `true`: the same packet was sent on an older link already, see "A short break". Of our own, also for folders |
| `text` | at most 256 KiB |
| `url` | only `http://` and `https://`, at most 8 KiB |

`kdeconnect.share.request.update` changes the two totals while files are still coming.

- One file at a time per device. The connection for the first waiting file is opened at once, because
  the sender waits only some seconds for it.
- No `payloadSize`, or 0: an empty file, without a connection (but see "The answer for a file"). `-1`: the size is unknown.
- **A file is complete** when at least `payloadSize` bytes came, whatever ended the stream. More bytes
  are kept, because a phone may announce a wrong size. With an unknown size, the stream must end with
  a TLS `close_notify`. Everything else is deleted.
- A refused file: we connect and close at once, so that the sender stops waiting.
- At most 1 024 files wait per device, a file has at most 16 TiB, 30 s of silence end a transfer, and
  a batch ends when its next file does not come within 10 s. If it comes
  within 10 min after all, and nothing else came meanwhile, the batch goes on: the same totals and another name than that of its first file show it.

Sending:

- Only to a paired device that lists `kdeconnect.share.request` as incoming. A link is a packet with
  just `url`. A file has `filename`, `lastModified`, `numberOfFiles` and `totalPayloadSize`; never
  `open`, a size of `-1`, or a `.update` packet.
- One file at a time per device: the next packet goes out when the file before it is complete. Its
  file is open before that one gets its TLS `close_notify`, because the phone waits only 1 s for the
  next packet. But if it is not open after 5 s (it can come from a cloud drive), the one before it ends first: the
  phone gives up after 10 s of silence.
- Exactly `payloadSize` bytes are sent. If the file became shorter, or the transfer is stopped, the
  connection closes without a `close_notify`, so the receiver deletes its part.
- An empty file is a packet without `payloadSize` and without a connection (but see "The answer for a file").
- Files that were dragged over the edge are sent the same way, when the button is let go. Before that the other
  computer hears only how many there are (`files` in `deskweave.kvm.enter`), and nothing of the button that is held.

**The answer for a file (`deskweave.files.saved`).** Of our own. The name stands only in the two lists; no such packet is ever
sent. Incoming: "I close properly when your file is saved." Outgoing: "I wait for that." If the other side does not list it, as
KDE Connect and Weave up to 0.2.2, all stays as above, and nobody says whether a file was saved. If it does:

- The sender ends a file with its TLS `close_notify`, but does not close the connection. The receiver answers with its own
  `close_notify`, once the file has its final name. A connection that ends in another way means: not saved.
- While the receiver writes, it says now and then that it is still busy, as for a folder. The sender gives up after the same 5 minutes of silence.
- If the link was lost or replaced since the file was fetched, it gives up after 15 s of silence: the connection of a file outlives a short break, but
  then a sign of life comes soon. The same for a folder. Nobody knows then whether the file is there.
- A file is complete when all its bytes are there, however the connection ends. So one that is stopped after its last byte is still saved, and one whose
  sender is only gone is not lost. The sender counts it only with the answer.
- The next file is announced and sent while the answer is on the way: to wait first would cost a way there and back for each. But the
  end of that file, and the one after it, wait for the answer. So at most two files are open.
- An empty file has `payloadSize` 0 and a port. The receiver connects, and answers as for any other.
- "Saved" means: under its final name. It does not say that the disk has written it out.

**The rest after a break (`deskweave.files.rest`).** Of our own. In the lists it says, incoming: "I remember your last job, and
whether it was stopped here." Outgoing: "I may ask for its rest." A sender that lists both
names gives each file and folder of a job `job`, the `id` of the first packet of that job, and `place`, which of its files this is, from 0.

After a break nobody knows whether the receiver has stopped the job meanwhile. So the sender asks, with the packet of the first file that is not confirmed. It has
`job` and `place` as before, `rest`: true, a port, and as totals what is left. The receiver connects, and the sender sends nothing yet. When the question has its turn,
behind an older try that still runs, the receiver answers on that connection:

| Answer | Meaning |
|---|---|
| Byte 1 | Go on: the content comes now, on this connection. The other files follow as ever, with their `job` and `place` |
| A proper end without a byte | This file is saved already. The next one can come, without a question |
| Byte 2, and a proper end | No: the job was stopped here, a file of it could not be saved, or it is not known, as after a restart. The job is over |
| Anything else | One more break. The sender may ask again |

After an answer without "go on" the sender closes the connection. The receiver waits for that, for 30 s at most: only then the next file of this device has its turn.

- **Nothing more comes:** if the job ends at the sender for another reason, it sends an empty packet `deskweave.files.rest`. Then the last job is over for the receiver, as
  if it was stopped there.
- Weave asks for 24 hours after a break, at most once in 2 s, and more and more rarely, up to once a minute, while the link is there but nobody answers. It goes on after 10 breaks in a row without one more file that arrived, and gives up at the eleventh. A file whose size or time has changed since
  it was chosen, or a folder with other sums, is not sent any more.
- Later files for the same device wait behind such a job: the receiver remembers only the last one, so a later one would take its place.
- **What the receiver remembers** is one job for each device: the last one of which a file came. What a packet gets depends on that:

| The packet | None is remembered, or another one | This one, and its first file was seen | This one, but its first file was not seen | This one, and it was stopped here |
|---|---|---|---|---|
| The first file, `place` 0 | Comes, and is remembered | Comes, and begins from nothing | Comes, and begins from nothing | Is refused |
| A later file | Comes, and is remembered without its first file | Comes | Comes | Is refused |
| A question | No | Saved already, or go on | No | No |

- "Saved already" is said only of a file that this very run of Weave has saved as this place of this job, and only if it has saved all before it.
- A file without a `place`, as from a phone, has nothing to do with this table.
- For each device only its last job is remembered, in memory, until its right to send files is taken away. `place` and `job` are compared with that
  one and with nothing else.
- A file of a job that was stopped here is refused also without a question: the receiver connects and closes at once.
- The sender announces nothing else of the job before it has the answer.
- A question without `job`, `place` or a port, or from a device that does not list the name, is ignored.

**A short break.** After sleep all links are closed, and new ones are there about 2 s later. A payload connection is one of
its own and goes on. For what comes behind it:

- Before each file but the first of a batch, both sides wait up to 8 s for a link with the device. That is less than the 10 s
  after which a batch ends, so older versions keep it open, too. Nobody waits for a device that was unpaired.
- If the link is replaced while nobody has fetched the announced file, the sender sends the packet once more on the new
  link: the same `id` and port, and `again`. The port stays open all the time, for 30 s in all. The next file gets another port.
- The receiver ignores a packet with `again` if the last file that this device announced has the same `id` and port. If it could not
  connect for that one, or has taken the permission away since then, the packet is a new try. It is ignored, too, while the first try still runs.
  If that file was cancelled here before it had arrived, it is refused, as below. An older receiver
  takes it for another file and may report a failure, although the file is there: nobody listens on that port any more.
- Nobody says that an empty file without a connection has arrived. When the file behind it is fetched, that shows it, if both were announced on the same
  link. So the sender does not wait before that file
  and does not announce it again: if the link ends, the transfer fails.
- "Cancel" at the receiver ends what is there now. During a break the sender does not hear of it, and offers the next file when
  the link is back. The same if it still fetches the next file from a cloud drive. For 10 min (20 times the limit for a silent
  connection) after a cancel between two files, and for 30 s after one in the middle of a file, the receiver refuses such a file:
  its two totals are those of what was cancelled, also of its last update, and its name is not that of the first file of it. With
  that name, the same files are sent once more. A TCP connection that is closed at once tells the sender, so it stops. An empty
  file has none, so it is taken: else its sender would call it sent. 2 s after such a refusal, files with the same totals are new
  ones.
- If the connection of a file itself breaks, that file fails. Nothing goes on in the middle.

### Folder packets (`deskweave.files.folder`)

A whole folder in one connection. Of our own: KDE Connect has nothing for it. The same two features and the
same queue as for files, and only to a device that lists the packet as incoming.

| Field | Meaning |
|---|---|
| `name` | of the folder, made harmless like `filename` |
| `entries`, `bytes` | how many files and folders are in it, and the bytes of the files. Only for a first check of the free space |
| `numberOfFiles`, `totalPayloadSize` | of all that is sent together. The folder counts as one file |
| `payloadSize`, `payloadTransferInfo` | `-1`, and the port. The receiver does not look at the size |

The payload is a row of records. Numbers are little-endian. A name is a `u16` length (1 to 1024) and UTF-8.

| First byte | Then | Meaning |
|---|---|---|
| `F` | name, `u64` size, `i64` time in ms (0: unknown), the bytes | a file here |
| `D` | name | a folder here, and go into it |
| `U` | | go up |
| `E` | | the end, only at the top |

- **Complete** is only a stream with `E`, nothing after it, and then a TLS `close_notify`. Everything else is
  deleted. There is no version: a new kind of record needs a new packet.
- **The receiver believes nothing.** It ends the transfer at a name that is empty, `.` or `..`, or has a `/` or
  a zero byte, at an unknown record, `U` at the top, `E` further down, more than 32 folders in each other,
  1 000 000 files and folders, 16 TiB, or a path that is too long for its system. The names are cleaned like those of files,
  but a dot at the start stays. A name that is taken gets a number.
- It writes into a hidden folder of its own (outside of Windows with the mode 0700), and never into a file or folder that is there
  already. No record makes a link. The free space is checked with what was announced, then every 16 MiB and
  every 1000 files and folders.
- 30 s of silence from the sender end it, but before its first byte 5 minutes: after a break it counts each folder of the job once
  more when the receiver has connected (and has answered, if that was a question), and sends nothing meanwhile. The sender waits up to 5 minutes until the receiver takes more,
  because a slow disk needs long for many small files.
- To read a file can take minutes, if it is only in a cloud drive. So the sender always keeps the last 64 bytes back that it has read, and while the
  next ones do not come it sends one of them whenever nothing has gone out for 15 s. For the receiver these are bytes like all others, so older versions wait, too.
  The record of the first file goes out before that file is read. It has at least 20 bytes, enough for 5 minutes. A single file is read
  before it is announced.
- **The receiver answers with its own `close_notify`, once the folder has its final name.** The sender waits for that
  before it sends anything else. A connection that ends in another way means: not saved.
- **While the receiver works on the folder, it sends one byte now and then: "still busy".** At most every 10 s, and only
  after its disk has done something. What the byte is does not matter. The sender gives up 5 minutes after the last one, or after
  10 000 reads. It may read them only after its own end; what came before counts then.
- The sender ends with a TLS `close_notify` after `E`, and does not close the connection: after that, Windows would not
  tell the receiver of a reset any more. Versions up to 0.1.1 do close it.
- **A sender that stops a folder closes with a TCP reset**, also after its own end. The receiver looks for that after each
  step and right before the final name, and then deletes the folder. A stop in the very last moment can come too late.
  Between two Macs a reset right behind the end gets lost (macOS drops it): the folder is then kept, complete.
- The sender counts all folders of a batch before its first packet. It follows no link in a folder (on Windows also no
  junction), and leaves out what is not a file or folder. Files that are only in a cloud drive are fetched.
- Accepted: a `.git` arrives with its configuration, and git runs commands that stand in it. It is like an
  archive that somebody unpacks.

### Notification packets

Received only, from paired devices that may use `notifications-receive`.

#### `kdeconnect.notification`

A device shows a notification, changed one, or took one away.

| Field | Meaning |
|---|---|
| `id` | string of at most 1 024 bytes, or a whole number (KDE Connect on a computer). Without a usable one the packet is ignored. Notifications are told apart by device and `id` |
| `isCancel` | `true`: it is gone there, so it goes here |
| `appName`, `title` | one line, at most 100 and 200 characters. `appName` `Weave`, or `Deskweave` from an older version, is our own pop-up sent back, and is ignored, except from a phone (a device that takes `kdeconnect.notification.reply`) |
| `text` | at most 1 000 characters |
| `ticker` | used as the text only if `title` and `text` are both empty |
| `actions` | labels of buttons. The first 3 usable ones count, each at most 256 bytes; 40 characters are shown |
| `requestReplyId` | string of at most 128 bytes: a reply can be sent |
| `isClearable` | only `true` allows us to take it away on the phone |
| `time` | string, milliseconds since 1970: the order of the list, and which one goes when a device has more than 50. Without a usable one, or in the future, it is now |

Other fields, and fields with a wrong type, are ignored. Text loses control characters, direction
marks and other invisible characters, and longer text is cut with `…`. Links and markup stay the
plain text that they are.

- At most 50 notifications are kept per device, in memory only. The oldest goes first.
- **Icons** (a payload: PNG, at most 256 KiB, 1 to 1024 pixels wide and high) are fetched at once,
  also for a silent notification, with at most 4 connections for each device. `payloadHash` (at most
  64 bytes) says whether we have it already. An icon that is not here after 3 s is given up.
- An icon that we do not want, on a Mac and on Windows all of them: we connect and close, because a phone otherwise
  waits with an open port. This is done only for ports in the payload range.
- `silent` `true`: nothing pops up. It only changes a pop-up that is on screen, and not on GNOME.

#### What we send

Only to devices that list the type.

| Packet | Body | When |
|---|---|---|
| `kdeconnect.notification.request` | `{"request": true}` | a link begins with a device that may use `notifications-receive`: the phone answers with everything it shows. Phones are asked again 5 s later |
| `kdeconnect.notification.request` | `{"request": false}` | Weave stops, or no device may use `notifications-receive` any more. The app ignores it today |
| `kdeconnect.notification.request` | `{"cancel": "<id>"}` | the user dismissed a clearable one |
| `kdeconnect.notification.action` | `{"key": "<id>", "action": "<label>"}` | the user pressed a button. The label is sent exactly as it came, and is the one that the user last saw |
| `kdeconnect.notification.reply` | `{"requestReplyId": "<id>", "message": "<text>"}` | the user replied, with at most 5 000 characters. Each reply ID works once |

A lost link keeps the list, but nobody can reply until the device lists the notification again. What
a phone (a device that takes `kdeconnect.notification.reply`) has not listed again 10 s after the
link began is gone there, and is removed here. Computers never list theirs again, so theirs stay.

### Screen packets (`deskweave.screen.look` and `deskweave.screen.show`)

How one computer comes to see the screen of another one (`docs/plan/11-screen.md`). The picture does not go over this link: two
programs exchange it by UDP, and here they only learn of each other. Only with the Cargo feature `screen`.

`deskweave.screen.look` comes from who looks: it needs `screen-look` where it arrives and `screen-show` where it starts.
`deskweave.screen.show` comes from who is seen, the other way round. Each has `do` and `number`:

| Type | `do` | With | Meaning |
|---|---|---|---|
| `look` | `ask` | `version` | May I see your screen? |
| `show` | `asking` | `version` | At once, and always: it is up to somebody here, or to "always" |
| `show` | `yes` | `port`, `key` | The program here waits at this UDP port of the address of the link |
| `look` | `key` | `port`, `key` | The same of the other program. Before this no picture is taken |
| `show` | `no` | `why`, [`again`] | There will be none. `again`: so many seconds nobody is asked. Also with `end`, after `stopped`, `permission` and `no_answer`. More than an hour counts as one |
| both | `end` | `why` | It is over |

```json
{"id":1712000000000,"type":"deskweave.screen.look","body":{"do":"ask","number":7,"version":1}}
{"id":1712000000001,"type":"deskweave.screen.show","body":{"do":"asking","number":7,"version":1}}
{"id":1712000000002,"type":"deskweave.screen.show","body":{"do":"no","number":7,"why":"no","again":60}}
```

- **`number`** is given by who looks and is higher each time. It counts for one link. What has another number is ignored, and so is
  an `ask` that is not higher than the last one.
- **`version`** is the highest version of the messages between the two programs that a side knows. The lower one counts.
- **`key`** is a public key in base64, at most `200` letters, made for this one time.
- **`why`** with `no`: `no`, `no_answer` (nobody answered the question), `closed` (who asks was just here and went again, or began often with "always"), `stopped`, `busy`, `locked`, `off`, `no_sign`, and what the program says:
  `nothing_to_show`, `permission`, `broken`. With `end`: `closed` (who looks), `stopped` (who is seen, or its service ends), `silent`, `refused`,
  `display_gone`, `nothing_to_show`, `no_view` (the program of who looks does not start, or the app gave it words that it does not know), `permission`, `no_answer` (to the question of the desktop), `locked`, `hidden` (nobody could see the picture for 30 s), `locked_home` (the computer of who looks was locked), `broken`, `version`, `no_sign`. An unknown one counts as `broken`, and no text of the other computer is shown.
- **One session at a time** on a computer, in one direction. Everybody else hears `busy`. If both ask at the same moment, the request
  from the lower device ID stays, and the other one is dropped by both without a word. An `ask` that came on a link that is gone is dropped, too.
- When the link ends or is replaced, or a right is taken away, the session is over at both sides without a packet.

| Limit | Value |
|---|---|
| Until `asking` or `no` | `5 s` |
| From `asking` to `yes` or `no`, where one looks | `50 s`, then `silent` |
| Until the app shows the question | `10 s`, then `no_sign` |
| The question | `30 s`, then `no_answer` |
| Until the program names its key | `5 s` |
| From `yes` to the connection of the two programs | `10 s` |
| From there to the first picture | `15 s`, then `nothing_to_show` |
| A question of the desktop or of macOS, which does not count for that | `60 s`, then `no_answer` |
| Looks with "always" from one computer | three at once, then one every `20 s`. Else `no` with `closed` and `again` |
| After a no, also to the desktop there, and after a stop where the screen is seen | `60 s`, and twice as long each time, at most `1 h`. An hour after that, or with a yes, it begins anew |
| After a question that nobody answered | the same, at most `5 min`. It never makes a longer wait after a no shorter |
| After a question that ended in another way | the same from `5 s` on, at most `5 min`, with the word `closed`, so that nobody can open questions without end |

### The way of the picture (UDP)

Between the two programs `deskweave-media`, on the ports from `deskweave.screen.show` and `deskweave.screen.look`. Who looks listens there and sends one
packet with the letter `W` first, for the firewalls. **Who is seen calls**: QUIC version 1, TLS 1.3 with raw public keys at both sides (RFC 7250), and ALPN
`weave-screen`. Ed25519 for the keys, X25519 and AES-128-GCM, and nothing else. Each side takes only the key that came over the paired link. A call with another key fails and leaves the session as it was. Each call is answered with a Retry of QUIC
first, and only the one address goes on.

A message is its length (4 bytes), its kind (1 byte) and so many bytes of content, all in network order. Each part of a picture has a
stream of its own; the rest goes through one lasting stream each way, which begins with the first message in it.

| Kind | From | Content |
|---|---|---|
| `1` part | who is seen | up to `1 MiB`, one part. What is in it: `crates/deskweave-media/src/tiles.rs` |
| `2` place | who is seen | where the pointer is in the picture: x and y (2 bytes each), or nothing while it is elsewhere |
| `3` note | who is seen | `1`: the desktop asks, `2`: the network is slow, `3`: the computer is slow, `4`: the display is off to save power, `5`: it is on again, `6`: neither of the two any more (`2` and `3`) |
| `4` got | who looks | number of a part that has arrived whole (4 bytes) |
| `5` drawn | who looks | number of the newest picture that the view shows (4 bytes). Those before it count, too |
| `6` seen | who looks | `1` if somebody can see the view, else `0`. The first message: only with it the two are connected |
| `7` shape | who is seen | the pointer: width, height, and x and y of its tip (2 bytes each), then its dots `0xAARRGGBB`, the colours multiplied by A, packed with LZ4. At most `384` x `384` |
| `8` screens | who is seen | from which picture on (4 bytes), which screen is shown and how many there are (1 byte each), both from 1. Only if there are `2` to `9`: before the first picture, and as the answer to each `9` |
| `9` choose | who looks | the screen that it wants to see (1 byte), `1` to `9` |

What breaks this ends the session, as does a number that was not sent or comes twice, a second lasting stream, more than 40 notes or 40 `8` in 10 s, or a third picture before the first of them is *drawn*. Of the places and shapes the view takes only the newest, as often as its screen can show it.

**Several screens.** They count from left to right, and the upper one first. How many there are stays as it is until the end. The screen changes only for a `9`: at most once in 500 ms, and not before
who looks has drawn the picture that the last `8` names. Of several `9` only the newest counts. The number in `8` is that of the first picture of the screen; of the last picture before it if the new one looks the same or is dark. A dark one
is told by a note `4` before its `8`, also if the one before was dark. If the wanted one is gone, the next one is shown, and if that is the old one, `8` says so. Who looks sends no second `9` before it has the `8`.

**The end.** Who ends it resets a stream of its own, and the other end answers by closing the connection. Both do it with the
number of the reason: `0` `closed`, `1` `stopped`, `2` `silent`, `3` `refused`, `4` `display_gone`, `5` `nothing_to_show`, `6` `permission`,
`7` `broken`, `8` `version`, `9` `locked`, `10` `hidden`. `11` is only a word for the own service, `no_view`. From who looks, `0`, `1` and `4` all mean `closed`, and any other one `broken`. From who is seen, `2`, `3`, `8` and `11`
mean `broken`, and so does a number that the other end does not know: an older Weave takes `10` for `broken`, and its sentence is "The picture ended". Without an answer it is over after `300 ms`.

| Limit | Value |
|---|---|
| One call, and all of them | `3 s`, `10 s` |
| Calls at the same time | `8` from the address of the other computer, `8` from all others |
| At rest | a PING of QUIC after `1 s` |
| Silence | after `5 s` to `7 s` the picture counts as old, after `10 s` the session ends |
| Parts at the same time | `32` |
| Pictures that are not drawn | `2` |
| The view cannot be seen | no new picture after the first one, and after `30 s` the end. They begin with the first picture, if that comes later |

### Limits and timeouts

| Limit | Value |
|---|---|
| Max identity packet length | `8 192` bytes |
| Max post-TLS packet length | `1 048 576` bytes (1 MiB), and `8 192` bytes before pairing |
| Max values in a packet | `4 096`; a text is one value |
| TCP connect timeout | `5 s` |
| TLS handshake timeout | `5 s` |
| Identity read timeout (plain-text and encrypted) | `1 s` |
| Payload port range | `1739–1764` |
| Payload offer/read timeout | `30 s` |
| Max simultaneous open payload offers | `4` |
| Pairing request timeout | `30 s`; then `120 s` for our own yes, if we asked. A new link does not start it again |
| Max pairing clock skew | `1 800 s` (30 minutes) |
| A try of the number | `10 s` in all; a line of `deskweave.number.*` at most `512` bytes; three wrong ones stop it, then one for each "New number" for `10 min` |
| Per-key rate limit (UDP IP, TCP IP, device ID) | 1 per `500 ms`, max `1 024` tracked keys. Our own ordinary announcements (without `callBack`), which come back to us, do not count for our address: another Weave can have it, too, in another account of this computer. If two devices call each other in that time, the one stays that says whom it is for (`targetDeviceId`); if both or none do, the one from the lower device ID. After a call that failed, the device may call at once, and it is called once more after `1.1 s` (`2.2 s` if the caller has the lower ID; Android refuses a second call within `1 s`) if it has not |
| Pairing failure lockout | `5` failures per IP in `10 min` (refused, run out, taken back, or gone with the link), max `1 024` tracked IPs |
| Max simultaneous unpaired links | `42` |

## Discovery

Weave discovers peers over UDP broadcast and mDNS on the daemon's single thread.

### UDP announce targets

Announcements are sent to the following
deduplicated list in order:

1. `255.255.255.255:1716`.
2. The directed broadcast address (port `1716`) of each real, non-loopback IPv4 adapter
   (private RFC 1918 ranges first, then usable link-local `169.254.1.0–169.254.254.255`),
   excluding virtual, container, VM, and VPN adapter names (`docker`, `vethernet`, `virbr`,
   `vmnet`, `virtualbox`, `vbox`, `tailscale`, `wsl`, `hyper-v`, and prefixes `br-`, `veth`,
   `zt`, `utun`, `tun`, `tap`). Adapters with prefix `/31` or `/32` are kept in the
   address list but skipped for broadcast.
3. Entries from `announceTo` in `config.json` (`"ip"` defaults to port `1716`, or `"ip:port"`).
   Invalid entries are warned once at startup and skipped.
4. The last address (port `1716`) of each paired device, if it is in the network of one of the
   adapters. A phone whose screen is off does not hear broadcasts. The address is `lastAddress` in
   the device's file under `trusted/`. Only a private or link-local address is saved.

Announcements are sent at startup, on `deskweave refresh`, and after a network change.

If the system refuses UDP port `1716`, because another program holds it for itself, the daemon announces from any free port
and does not hear the announcements of others. `status` then has `"udp_blocked": true`. The next start tries again.
Without mDNS, others find such a computer only when it announces itself: at its start, after a change of the network, or with `refresh`.
A paired device without a link is also called alone, see "Who calls whom" in `docs/architecture.md`.

### mDNS (`_kdeconnect._udp.local`)

Enabled by default (`"mdns": true` in `config.json`). Uses a single UDP socket bound to
`0.0.0.0:5353` with `SO_REUSEADDR`, `SO_REUSEPORT`,
multicast TTL `255`, multicast loopback enabled, joined to `224.0.0.251` on each counted adapter.

Published records (TTL `120` s; cache-flush bit set on SRV, TXT, and A):

| Type | Name | Value |
|---|---|---|
| `PTR` | `_kdeconnect._udp.local` | `<deviceId>._kdeconnect._udp.local` |
| `SRV` | `<deviceId>._kdeconnect._udp.local` | priority `0`, weight `0`, port = TCP port, target `<deviceId>.local` |
| `TXT` | `<deviceId>._kdeconnect._udp.local` | `id=<deviceId>`, `name=<deviceName>`, `type=desktop`, `protocol=8` |
| `A` | `<deviceId>.local` | one record per counted adapter IPv4 address |

At startup and after each network change, Weave sends one `PTR _kdeconnect._udp.local`
query and two unasked responses 1 s apart. On shutdown it sends one response with TTL `0`
(goodbye) before removing the control socket. Queries for `_kdeconnect._udp.local` or for our
SRV, TXT, or A names are answered with the full record set to `224.0.0.251:<port>`. Discovered
peers with `protocol >= 8` undergo the same checks as UDP announcements before connecting over
TCP. The address to connect to is that of the packet's sender if one of the A records has it, else
the first private or link-local one of the peer, else the sender's.

### Network changes

No polling is used. Linux watches `NETLINK_ROUTE` (`RTMGRP_LINK | RTMGRP_IPV4_IFADDR |
RTMGRP_IPV4_ROUTE`) and macOS watches `PF_ROUTE`, both via `tokio::io::unix::AsyncFd`. Windows calls the daemon at a
change of an address, and when it wakes up. After
an event, the daemon waits until 1 s passes with no further events (each event resets the 1 s
timer; no timer exists while idle), and at least 3 s after its last look. If the set of `(ip, broadcast)` adapter pairs changed, or
Windows woke up, it re-announces on UDP, rejoins multicast on new adapters, and repeats mDNS startup announce and
browse. What happens to the links stands in section 5 of `docs/architecture.md`.

## Mouse and keyboard (`deskweave.kvm.*` and input lane)

The **sender** has the mouse and keyboard in use and drives the **receiver**. The receiver
must allow `kvm-receive` to the sender, and the sender `kvm-send` to the receiver. No device may use
either at first. While no device may use `kvm-receive`, no backend is opened. The packets of a device
that may not are dropped with a `debug` log. Unpaired devices are always ignored. The sender opens
the edge to a receiver only if that one lists `deskweave.kvm.enter` in `incomingCapabilities`.

The feature `kvm-receive` takes `enter`, `leave`, `events`, `move`, `lock` and `ping`, and sends
`lane`, `return` and `pong`. The feature `kvm-send` is the other way round. Whoever may use one of the two sends and takes
`place`. See "Capability lists".

**How far a step goes (`deskweave.kvm.scaled`).** The name stands only in the two lists; no such packet is ever sent. If both
computers have it in their lists, `dx` and `dy` count scaled pixels, both ways: at 200 % one of them is two pixels of the
screen. So the pointer goes as far over there as at home, counted in what a screen shows. If one of them does not have it, the
steps count as they always did: in real pixels on Windows, X11 and GNOME 46, and scaled ones elsewhere. The sender takes the scale of
the moment in which its pointer goes over, on Windows that of the main screen, where its pointer waits. The receiver on Windows takes
that of the screen under the pointer. X11 has one scale for all screens, `Xft.dpi` divided by 96, or 1 if the desktop does not set
it. The sender tells its scale in `enter`. The receiver counts the push that leads the pointer home at its edge in steps times that
scale, so that it is never longer for the hand than with undivided steps.

### Place packet (`deskweave.kvm.place`)

`{"edge": "left", "chosen": true, "taken": ["top"]}`: "I stand at the left edge of your screen, and at the top of mine is another one". So two computers stand opposite each other after one answer.

| Body field | Type | Notes |
|---|---|---|
| `edge` | string | `left`, `right`, `top`, `bottom`, or `none`: I stand nowhere. The sender turns its own edge round. The packet is ignored if it is anything else. |
| `chosen` | boolean | Whether somebody chose it at the sender since both agreed last. Missing or anything else: `false` |
| `taken` | list of strings | The edges of the sender where a third computer stands: `left`, `right`, `top`, `bottom`. Only that, never which one. Anything else in it is ignored. Missing: none |

- **It is about the sender and the receiver only.** It names nobody, and no third computer ever moves. If another one stands at that
  edge, nothing happens, and the choice is forgotten: it would come hours later, when the edge gets free and nobody thinks of it.
- **Taken there is taken here, at the edge across:** where the other one has a third computer at its right, it cannot stand at the
  left of this one. The app gets those edges in `takenThere` of the command `kvm`, seen from here.
- **It gives no right.** It is sent and taken only while the other one may use `kvm-send` or `kvm-receive`. Without that, and with a
  lock of the administrator on both features, it is not listed and is dropped. An older version does not list it: it is told nothing.
- **When:** at the start of a link, and when the place of the receiver or the taken edges change at the sender, in the same step. There is no answer to it as such.
- **Who follows whom:** each side keeps one mark for the other one, `placeFollows` in its trust file. Only a packet with
  `chosen` moves anybody, and only at a side that follows.

  | What happens | The mark here | The mark there |
  |---|---|---|
  | They are paired | follows | follows |
  | Somebody chooses a place here, or takes it away | chosen, and it is told with `"chosen": true`, also if it fits what the other side told last: that may be old by now | follows: it takes the opposite, and tells that with `"chosen": false` |
  | A side hears the edge where the other one stands already, or chooses it | follows | follows, as it hears the same |
  | Both choose at the same moment, and it does not fit | chosen: nothing moves | chosen: nothing moves |
  | Somebody chooses a place here that `taken` of the other side excludes, or `taken` comes to exclude it | follows: the next choice counts on whichever side it is made. If somebody has chosen another place there, this one takes that | its mark stays, and nothing moves |
  | Right after the number, while this one chooses for both (`deskweave.setup.take`), somebody chooses a place here | chosen, and told with `"chosen": true` as always. Each press on "Choose the side" tells the place here once more if the two differ, also without a new place | follows, also if somebody chose there before. Not by the first word of a link, not by `none`, and not to an edge where another device stands. The same choice with other `taken` edges is no new one |
  | Then somebody chooses here what was told | follows | follows, as it hears that it fits |
  | Both choose what the other one had told, at the same moment | follows, and it does not fit: nothing moves | the same |
  | One takes the other away, and that one places it at the same moment, or both do so without a link | chosen, no place | chosen, and its place stays |

  So once both agree, the next choice counts, on whichever side it is made. An app can say that two choices differ, and offer the place
  that only the other side has: the service gives it what was told, in `told` of the command `kvm`. It is null as long as nothing was
  told, or while the place follows. What both had agreed on is `none` there after a new choice, until the other side answers.
- **`none` with `chosen`** takes the place away at a side that follows. That is no choice there, so it follows the next one, too.
- **Paired with an older version:** its trust files have no mark. That counts as chosen, so no old place moves by itself. An older version ignores the field.
- **Not now:** while a pointer is away or a guest is here, a place waits until everybody is home. The place of one device follows at most 6 times in a minute, and
  3 times in 10 minutes where the desktop can ask somebody for it (GNOME and KDE). Then it waits, and the last word counts. After a no the desktop
  is not asked again for it.
- **At most 30 new places of one device in 60 s** count, the rest is ignored. A new link does not start the time again.

### Session packets (TLS)

| Packet | Body | Meaning |
|---|---|---|
| `deskweave.kvm.enter` | `{"route": u32, "edge": "left"\|"right"\|"top"\|"bottom", "position": 0.0..1.0, "lanePort": u16, "files": u32, "capsLock": bool, "scale": f64}` | Sender's pointer enters this screen at the given edge and fraction. `route` is higher than in any earlier `enter` on this link. `lanePort` is the sender's UDP lane port. Replaces any previous active route from the same sender (releasing held input first). `files` only if files are dragged along, see below. `capsLock` only if the sender knows whether its Caps Lock is on: the receiver may then make its own the same, before anything is typed. It is told once; the key itself goes over like any other. Without the field, or with something else than `true` or `false` in it, nothing is changed. `scale` only if the sender divides its steps, see "How far a step goes": by so much. |
| `deskweave.kvm.leave` | `{"route": u32}` | Ends the active session for `route` and releases every pressed key and button for it. |
| `deskweave.kvm.events` | `{"route": u32, "events": [Event...]}` | JSON-form events. Every event is sent here, also while the UDP lane works. |
| `deskweave.kvm.move` | `{"route": u32, "moveSeq": u32, "dx": f64, "dy": f64}` | Move number and running motion totals since `enter`, used while the UDP lane is unavailable. |
| `deskweave.kvm.lane` | `{"route": u32, "lanePort": u16}` | Receiver's reply to `enter`: it accepts, and this is its bound UDP input-lane port. `0`: this link has no lane, use TLS only. The first versions sent no `route`. `"mouse": false` only if the receiver has no mouse, so that its pointer may be invisible. |
| `deskweave.kvm.return` | `{"route": u32, "position": 0.0..1.0, "why": string}` | The receiver gives control back and has already released everything. `position` is the place along the edge named in `enter`; it is missing if the pointer did not leave through that edge, or the receiver cannot tell where. `why` only if the receiver cannot be driven at the moment, see below. |
| `deskweave.kvm.lock` | `{"route": u32, "on": bool}` | While on, the receiver does not give control back at its edge (the sender's user pressed Scroll Lock). Off again with each `enter`. |
| `deskweave.kvm.ping` | `{"route": u32, "files": u32}` | Are you there? Sent every `500 ms` while the sender has no working lane, without `files`. With it once at the end of a drag, see below. |
| `deskweave.kvm.pong` | `{"route": u32}` | The answer, only while `route` is active. |

**Dragged files.** `files` is only for what the receiver tells its user; who does not know it ignores it. It never moves a
file and gives no right.
- In `enter`: so many files or folders come along, 1 to 10 000. Any other value counts as missing.
- In `ping`, at most twice for a drag: more than 0 means that the button was let go, and so many files are sent now. 0 means
  that none will come: Escape, or they cannot be sent after all. A receiver that does not know the field answers `pong`, as always.
- The receiver takes what the same device begins to send first after that for the dropped files, if it begins within
  10 s. Then it stops waiting. While the device still sends something else, this time does not run.
- Without the feature `files-receive` for that device, nothing is shown.

JSON `Event` form (codes are Linux evdev codes on every platform, e.g. `BTN_LEFT = 272`,
`KEY_A = 30`):

- Button: `{"seq": u32, "moveSeq": u32, "fence": [dx, dy], "button": {"code": u16, "pressed": bool}}`
- Key: `{"seq": u32, "moveSeq": u32, "fence": [dx, dy], "key": {"code": u16, "pressed": bool}}`
- Discrete scroll: `{"seq": u32, "moveSeq": u32, "fence": [dx, dy], "scroll": {"axis": "vertical"\|"horizontal", "v120": i32}}`
- Smooth scroll: `{"seq": u32, "moveSeq": u32, "fence": [dx, dy], "scrollSmooth": {"axis": "vertical"\|"horizontal", "value": f64}}`

The edge in `enter` is also the way back. When the pointer pushes out through it, or somebody uses
the mouse of the receiver itself, or it takes `kvm-receive` away there, the receiver sends `return`.

One sender drives a receiver at a time. A new `enter` from another one ends the session of the
first with `return`. A computer that drives another one ignores `enter`.
For one second after somebody used the mouse or the emergency keys here to take control back, `enter` is answered with
`return`. The computer that lost it waits twice as long each time that this happens again within 10 s after its last wait, less than 2 s after
it came in: 2 s, 4 s and so on, at most 30 s. After the first second the `return` has the `why` `not_now`. The wait is forgotten when the pointer goes from here to that computer.
With the Cargo feature `screen`, every `enter` hears `not_now`, too, while somebody here is asked who may see the screen.

**Why not.** A computer with Windows cannot be driven at times. Then it ends the session with `return`, and answers each `enter` with
it, as long as that lasts. `why` is one of these words, and for any other the sender says only that it does not work right now:
- `raised`: a program with more rights is in front, such as one that runs as administrator. Windows takes no input for it from others. What was held is let go as soon as another program is in front.
- `locked`: it is locked, or asks for permission.
- `remote`: somebody uses it through a remote desktop.

On Windows and on Wayland `why` can also be `hangs`: for 5 s the desktop, or a program there that listens to the mouse or the keyboard,
took nothing of what came. It has no sentence of its own at the sender.

A computer with GNOME or KDE also answers an `enter` with `locked`, while the lock lasts for which the desktop has ended the control. The end itself has no `why`. After that, and when the
portal has gone, the next `enter` opens it again: `lane` comes when the desktop is ready, or `return` with `not_now` after 500 ms.

Pressed keys and buttons are released on `leave`, a new `enter`, link loss, unpairing, receiving
turned off, daemon shutdown, or after `3 s` in which the sender sent nothing at all. Any
authenticated lane datagram (PING included, a replay not) and any `deskweave.kvm.*` packet counts.

If nothing came for `2 s` or longer, the next packet ends the session before it is looked at: what is held is let go,
and `return` goes out. After that time without an answer the sender has given up, too, so both must use the same time. The
time in which the receiver itself slept or was stopped counts. A new `enter` right behind it begins a new session.

### Input lane (UDP)

One UDP socket per daemon, bound to `0.0.0.0:0` only while receiving is active or the daemon
drives another computer. Datagrams are
accepted only from the canonical IP of a connected paired link; others are dropped without
decrypting.

#### Keys

Call rustls `export_keying_material` on the link's TLS session with label
`EXPORTER-deskweave-input-lane-v1`, no context, length `64` bytes:

- Bytes `0..32`: AES-256-GCM key for datagrams sent by the **TLS client**.
- Bytes `32..64`: AES-256-GCM key for datagrams sent by the **TLS server**.

Only TLS 1.3 links have a lane. Keys, sequence numbers and the replay window live as long as the
link, or until the device is unpaired. After that, the lane of this link is never used again: a device
that is paired again on it gets one with its next link.

#### Datagram format (at most `1 200` bytes)

| Offset | Size | Field |
|---|---|---|
| `0` | `2` | Magic `44 57` (`"DW"`) |
| `2` | `1` | Version `01` |
| `3` | `1` | Type: `1` MOVE, `2` EVENTS, `3` PING, `4` PONG |
| `4` | `8` | Sequence number, `u64` little-endian, per direction, starting at `1` |
| `12` | `n + 16` | AES-256-GCM ciphertext of body, followed by 16-byte tag |

Encryption uses `ring::aead::AES_256_GCM`:

- Nonce: 4 zero bytes followed by the 8-byte little-endian sequence number.
- Additional authenticated data (AAD): header bytes `0..12`.
- Reject datagrams with bad magic, version ≠ `1`, unknown type, sequence `0`, failed tag,
  repeated sequence number, or sequence number `max - 64` or older (64-slot sliding replay
  window, checked only after authentication succeeds).

#### Bodies (all little-endian)

- **MOVE (`1`):** `route u32`, `move_seq u32`, `event_seq u32`, `dx f64`, `dy f64`. `dx` and `dy`
  are finite running totals since `enter`. `move_seq` numbers the moves of a route from `1`;
  `event_seq` is the last event sent before this move (`0`: none).
- **EVENTS (`2`):** `route u32`, `count u8` (`1..=8`), then `count` events, each:
  `seq u32`, `move_seq u32`, `fence_dx f64`, `fence_dy f64`, `kind u8`, followed by:
  - `1` BUTTON: `code u16`, `pressed u8` (`0` or `1`)
  - `2` KEY: `code u16`, `pressed u8` (`0` or `1`)
  - `3` SCROLL: `axis u8` (`0` vertical, `1` horizontal), `v120 i32`
  - `4` SCROLL_SMOOTH: `axis u8` (`0` vertical, `1` horizontal), `value f64` (finite)

  `seq` numbers the events of a route from `1`. `move_seq`, `fence_dx` and `fence_dy` (the
  **fence**) are the number and totals of the last move sent before the event.
- **PING (`3`) / PONG (`4`):** `t_us u64`. Receiver answers PING with PONG carrying the same
  `t_us`.

#### Order

These rules are TwinDesk's (`shared/inputlane.js`): a click never overtakes a move, and a move
never overtakes a click.

The receiver:

- applies totals (from a MOVE or a fence) only if their `move_seq` is newer than the last one
  applied, and then injects the difference. The pointer never goes back to an older position;
- holds a lane MOVE until event `event_seq` has been applied. Only the newest one is kept;
- applies each event once, in order, and its fence before it;
- holds a lane event that arrives before an earlier one, up to 255 numbers ahead. Later ones are
  dropped: their TLS copy comes;
- skips missing events only when TLS delivers a later one. TLS keeps the order, so the missing
  ones were never sent. A lost lane datagram never costs a key release;
- limits one scroll event to 100 clicks, ignores totals beyond `1e9` pixels and codes above `0x2ff`, and ignores a
  `deskweave.kvm.events` packet with more than 256 events.

The sender:

- sends **every** event on TLS too, once and in order, whether the lane works or not;
- uses a higher `route` for each `enter` on the same link, starting at `1` or above. The receiver
  ignores an `enter` whose route is not higher than all earlier ones on that link;
- sends a lane PING every `250 ms` while it drives. After 3 without a PONG the lane is down: moves
  go as `deskweave.kvm.move`, with a `deskweave.kvm.ping` every `500 ms`, until a PONG comes;
- sends a move at most every `2 ms`, and the last one again after `8` and `24 ms` and with each
  PING for `3 s`;
- puts the last events of the route, up to 8, into every lane EVENTS packet, and sends the last such packet again `8` and `24 ms`
  after its newest event. So an event that the lane lost comes a moment later and does not wait for TCP. The
  receiver drops by `seq` what it has. A repeat of a held key starts no times of its own;
- repeats a held key itself, after `500 ms` and then every `33 ms`, as another press of that key.
  A receiver whose system repeats held keys ignores these;
- gives up when `lane` does not come within `1 s`, or when it hears nothing for `2 s`. Any PONG
  and any `deskweave.kvm.*` packet of the receiver counts. If then nothing on the link's TCP
  connection is acknowledged for `3 s`, the link ends, too.

#### Normative test vectors

Key: `000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f`
(fixture: `crates/deskweave/tests/fixtures/lane-vectors.json`).

| Case | Body (hex) | Datagram (hex) |
|---|---|---|
| MOVE, seq 1, route 7, move 3, after event 1, dx 12.5, dy -3.25 | `07000000030000000100000000000000000029400000000000000ac0` | `445701010100000000000000e29775307dc11e085f9d4f76ed53b2f6697d14cf960c3a61561efadb82a7145c6720d0159748938f7b1a097b` |
| EVENTS, seq 2, route 7, one event: seq 1, fence move 3 at (12.5, -3.25), KEY 30 pressed | `0700000001010000000300000000000000000029400000000000000ac0021e0001` | `4457010202000000000000009462c50c71c2cb954f1a383f58f3da83de62831731796aa7ac67deb6cc1d3ff24be6d7b41478406644ed9305ea2bf1a3e4` |
| PING, seq 3, t_us 1234567 | `87d6120000000000` | `44570103030000000000000069678f32ab4260bf3ae386896692b588cdafe1ff2dd9e8f8` |

Flipping any single bit in a datagram must make decoding fail.
