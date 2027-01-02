# Weave architecture

These decisions apply to every task. Only the architect changes this file. A plan may narrow a
rule for its task; it never silently breaks one.

## 1. Goal and priorities

One app that does what TwinDesk does for computers and Android phones (see
`twindesk-reference.md`), as light as possible. When two goals conflict, this order wins:

1. **Security.** Nothing reaches a device that is not paired. No shortcuts in crypto.
2. **Lightness.** Small idle memory, zero idle CPU, small binaries. Measured in CI (section 9).
3. **Feature parity with TwinDesk** on the supported platforms.
4. Code size and simplicity.

## 2. Platforms

| Tier | Platform | Notes |
|---|---|---|
| 1 | Linux x86-64: X11, and Wayland on GNOME 46 and 48+, KDE Plasma 6.1+, wlroots (sway, Hyprland) | Main development platform |
| 1 | macOS 13+ on Intel (`x86_64-apple-darwin`) | macOS 26 is the last Intel release. Rust has this target at Tier 2 since 1.90, so our CI is the safety net. |
| 1 | Android 10+ and LineageOS 18.1+ phones | Through the stock **KDE Connect** app (F-Droid build, no Google services) and ADB. We write no phone app. |
| 1 | Windows 11 (`x86_64-pc-windows-msvc`). Windows 10 should work, too | Built and tested in every pull request that touches programs. Windows on ARM runs the same programs; the tests run there after a merge. Windows 10 has no tests of its own: used on one computer with 22H2, parts tried on Windows Server 2022. What is still missing stands in plan 19. |
| 1 | macOS 13+ on Apple silicon (`aarch64-apple-darwin`) | In the same disk image as Intel. Only a release builds that half, and starts it on such a Mac; the tests run there after a merge. |
| 2 (later) | Linux arm64 | Should mostly just build |
| 2 (later) | Browser page for iPhone and others | Late milestone |
| Not planned | Native iOS app | |

Minimum toolchain: Rust 1.101.0, pinned in `rust-toolchain.toml`.

## 3. Processes

| Binary | Crate | Runs | Holds |
|---|---|---|---|
| `deskweaved` | `crates/deskweave` | Always, started at login | Network, pairing, input, clipboard, files, notifications, phone link, tray icon |
| `deskweave` | `crates/deskweave` | When run | Command-line control. Talks to the daemon over the control socket. |
| `deskweave-ui` | `crates/deskweave-ui` | Only while the window is open | Slint UI, always built by itself (`-p deskweave-ui`). Exits when the window closes. Talks to the daemon over the control socket. |
| `deskweave-icon` | `crates/deskweave` | Only on a Mac, while the icon is on (plan 18b) | The W in the menu bar and its menu. Started by the daemon. |
| `deskweave-media` | `crates/deskweave-media` (plan 11, not in a release yet) | Only while somebody looks at a screen, on both computers; later also for a phone view | Takes the picture on one side and shows it on the other, with the connection between the two. One process per session, started by the daemon. On GNOME and KDE the side that is seen starts a second one, which talks to the desktop and never reads anything of the other computer. |

Rules:
- Heavy libraries (Slint, QUIC, screen capture) are **never linked into `deskweaved`**. That is
  why the UI and media are separate crates and binaries.
- The UI talks to the daemon over the control socket (section 6), media over a private line. They hold
  no keys of the device. Media makes a key of its own for each session (plan 11).
- A program that people start uses the control socket. One that the daemon starts for one job gets a
  private line as its input and output, with one line of JSON for each message, and ends with it.
- On a Mac, what the daemon starts counts as Weave: the icon has the permission of the daemon to move the
  pointer and to type. So the daemon starts only programs of its own app and of macOS, by their whole path,
  and no variable names another one, except in a build for tests. The app opened from the menu of the icon is
  started by macOS and answers for itself, as after a double click.
- `deskweave` and `deskweaved` live in one package so that integration tests can start both
  (`CARGO_BIN_EXE_*`).

## 4. Network protocol

### 4.1 One protocol: KDE Connect v8

All devices, computers and phones alike, speak KDE Connect protocol version 8
([spec](https://invent.kde.org/network/kdeconnect-meta/-/blob/master/protocol.md)):

- **Discovery:** UDP broadcast of `kdeconnect.identity` on port 1716, plus mDNS
  `_kdeconnect._udp`. Listen on TCP 1716. If 1716 is busy (for example GSConnect runs on the
  same machine), use the first free port in 1716–1764 and announce it in `tcpPort`.
- **Connection:** TCP, identity with `targetDeviceId`, then TLS with the roles swapped as the
  spec says, then identity again inside TLS. Newline-terminated JSON packets.
- **Pairing:** between two computers with Weave only by the number (`deskweave.number.*`, plan 23a): four digits that one
  shows are typed on the other one, and CPace (draft-irtf-cfrg-cpace-21, ristretto255) over the TLS connection checks them
  without sending them. The pure machine is `number.rs`, the check `cpace.rs`. Phones and older programs still pair with
  `kdeconnect.pair` and `timestamp`, rejected if more than 30 minutes off, with the spec's 8-character code, and only the
  command `deskweave` gives that yes. Between two that name `deskweave.number`, `pair: true` is answered with `pair: false`.
- **Payloads** (files and large data): the spec's payload transfer on a separate TLS connection,
  ports 1739–1764.

Phones use the standard `kdeconnect.*` packets. Computer-to-computer features use our own
packet types named `deskweave.<feature>.<action>`, listed in `incomingCapabilities` and
`outgoingCapabilities`. Other KDE Connect clients ignore them. Our packet types are specified
in the plan that introduces them and collected in `docs/protocol.md`.

### 4.2 Our own TLS layer, not `kdeconnect-proto`'s

The crate `kdeconnect-proto` 0.2.1 (MIT) has usable packet definitions, but its certificate
verifier accepts every TLS handshake signature without checking it
(`verify_tls12_signature`/`verify_tls13_signature` return valid unconditionally). Certificates
are public, so anyone who has seen a paired device's certificate could impersonate it.
Therefore:

- We implement the KDE Connect transport ourselves with `rustls` 0.23 and the **`ring`** crypto
  provider (no `aws-lc-rs`, no C build tools).
- Our certificate verifiers check the handshake signature with the provider's real algorithms
  (`rustls::crypto::verify_tls12_signature` / `verify_tls13_signature`), then pin the peer
  certificate.
- We may copy packet structs from `kdeconnect-proto` with an MIT notice. We do not depend on it.
- A regression test must show that presenting a paired device's certificate without its
  private key fails.

### 4.3 Identity and keys

- Device ID: 32 lowercase hex characters from a random UUID, also the certificate's Common
  Name, as the spec requires.
- Own key: **ECDSA P-384** through `ring`, the same as KDE Connect's own desktop app
  (`core/sslhelper.cpp`: `NID_secp384r1`). `identity.rs` builds the certificate: subject `CN=<deviceId>, O=KDE,
  OU=KDE Connect`, valid from one year before creation to ten years after, random 160-bit
  serial. Peers may present RSA or ECDSA certificates; accept both.
- Trust store: one file per paired device holding its full certificate DER. Pinning compares
  the SHA-256 of the full certificate.

### 4.4 Abuse limits

From TwinDesk `SECURITY.md` and KDE Connect `core/backends/lan/lanlinkprovider.cpp`:

- At most 5 failed pairing attempts (refused, run out, taken back, or gone with the link) per remote address per 10 minutes.
  The 6th request is ignored until the window passes (TwinDesk `shared/pairfail.js`).
- At most one new connection per remote address, and one per device ID, every 500 ms
  (KDE Connect's rate limit). The limiter tracks at most 1024 keys. If a second address uses the
  same device ID in this time, it waits for 500 ms after its TLS handshake, and gets a connection only if the first one has
  not got a link: everybody can use the ID of another device. An announcement counts for the
  address that sent it, also if an mDNS answer names another one. A call of ours that fails is
  followed by one more within the same limits, after 1.1 s, or 2.2 s if our ID is the lower
  one, unless the device has announced itself again or called us by then. It goes only to the address and port of the
  announcement.
- Announcements cause at most 4 calls of ours at the same time for each sender, and 32 in total. A
  call counts until its TLS handshake ends, and for at least 500 ms. If a paired device announces another port than
  the one where it took our last call, both are called, for at most 1.5 s, and that
  counts as one call: so it can be 8 connections for a sender, and 64 in total. We call an address in an mDNS
  answer only if it is that of the sender or a private one.
- At most 42 unpaired links in total (KDE Connect's limit). An unpaired link may stay open so
  a phone can ask to pair later; this is why TwinDesk's 70 s rule is not used.
- The plain-text identity must arrive within 1 s of the TCP connection, and the encrypted
  identity within 1 s of the TLS handshake. Each is at most 8192 bytes.
- From an unpaired device, only `kdeconnect.identity`, `kdeconnect.pair` and the packets of the number are processed;
  a line of the number has at most 512 bytes, and a longer one reaches the check with an empty body.
  Everything else is dropped and logged at `debug`; the first such packet of a link is answered with
  `pair: false`. No more than 8192 bytes of a line are kept before pairing. A longer one is dropped as it comes, up to its end, with
  the same answer, and after each piece the other links get a turn.
- A packet has at most 4096 values (`MAX_VALUES`): in memory a small one takes up to 100 times its room in the text. A text counts as
  one value, however long it is. An honest packet has at most about 2300.
- All else than input goes to tasks that are done with it at once, without waiting for anything. After 4 KiB of it, or eight short
  packets, the link gives them a turn (`AT_ONCE`), so that several devices cannot send faster than one task works. Nothing is dropped,
  and no link waits for another. A ping of the pointer counts there, too: it can say that files were let go.
- A packet that offers a picture or an icon can wait until that is fetched. Of it only the size and the port are kept.
- These limits are for one device or one link, and there is none for all together. So what can be held grows with the number of paired
  devices. The most for each: about 7 MB for the 64 KiB of input below, 1 MiB of a line that has not ended, a copied picture up to the
  size that is set (10 MB at first), 4 MiB that wait to be written, and four icons of 256 KB, or five while the disk hangs. A device that is not paired can hold 8 KiB of a
  line, and its certificate: with certificates of 60 KB, the 42 that there can be (`MAX_UNPAIRED_LINKS`) took 13 MB when measured, more than
  the certificates alone.
- At most 384 calls that came in may be without an encrypted identity (`MAX_UNFINISHED`), and 128 on macOS, because a program may have
  only 256 files open there at first. One more ends another one, and refuses nobody. So a device gets in while all places are taken. The
  oldest one ends if it has had 400 ms (`HAD_TIME`); if none has, any one ends. The newest four from the
  address where a paired device was the last time, and the newest four with its ID, end last (`MAX_KNOWN`). That is a place and no
  right: both prove nothing. A paired device that has shown its certificate counts no more. All 384 took 9 to 12 MB
  when measured.
- For each link at most 4 MiB wait to be written, four of the largest packets there can be. If more waits, or for
  60 s there was no room for more, the link is lost (`MAX_WAITING`, `WRITE_WAIT`).
- For each link at most 64 KiB of packets for the mouse and the keyboard wait until they are done, counted as they came (`MAX_UNDONE`).
  Then this link is not read until there is room, and TCP lets the other side wait. This drops nothing, the other links go on, and what
  we send on this one goes out. A single packet that is longer than that is dropped: an honest one has at most about 44 KB.
  Steps of the mouse over UDP (4.5) have neither this limit nor an age: what the system kept of them is done, however late.
- At most four copied pictures are offered at a time. A fifth device waits for a place, unless something newer is copied.
- From a paired device, at most 30 new colours in 60 s count (`deskweave.colour`), also over several links. Each may be a write to the disk.
  The same number counts for the setup packets (`deskweave.setup.*`).

### 4.5 Fast input lane (computer to computer)

Pointer motion does not go through TLS while the lane works. It uses a UDP lane modelled on TwinDesk's tdv2
(`native/tdfast/src/wire.rs`):

- AES-256-GCM, a 64-bit sequence number in the nonce, a 64-packet replay window, at most 1200
  bytes per datagram.
- **The keys come from the TLS session** through the exporter
  (`export_keying_material`, label `EXPORTER-deskweave-input-lane-v1`), one key per direction.
  No key is ever sent in a packet.
- The exact wire format and our own test vectors stand in [protocol.md](protocol.md), "Input lane (UDP)".

## 5. Runtime and code rules

- **Threads:** one OS thread on Linux, always (the budget checks it). Exceptions:
  1. macOS gets exactly one more while mouse and keyboard sharing is on: its input tap must answer
     every system input event promptly, so it runs on its own CFRunLoop thread (plan 04c),
     sleeping at 0 CPU. At home the tap only looks, at motion without a button. While a neighbour may get
     dragged files, it also sees the left button and motion with it, and never a key; at a press it reads
     how often the pasteboard of drags has changed, not what is on it (plan 07c).
     When the pointer comes home, the thread of the tap that kept the input stays for one second beside
     the next one and lets pass what macOS still sends there, or a key would be lost.
     A third one, `kvm-tap-off`, sleeps for 200 ms beside them and then turns that tap off, in case its thread hangs.
  2. None any more: on Linux no way of watching the edges needs a thread (plan 04g, step 2).
  3. While the files feature uses the disk, and for one second after, that work runs in tokio's
     blocking pool: at most one job at a time per transfer, two when sending.
     Besides transfers of files and folders that is the clean-up when it is turned on, the check of a
     chosen folder or of files to send, the entries for the Linux file managers, `deskweave files`, the look whether what the icon shows or could not send is a folder, and the name of the receive folder for
     the pop-up about dragged files (one such question at a time). A slow disk
     must not freeze the pointer (plan 07).
  4. macOS, while a drag pushes at an edge that files may cross: one job in the same pool asks what
     is dragged and ends the drag, for 1.3 s at most, unless macOS itself does not answer. Then no other
     one is asked. Whether the files may be sent is asked as in 3 (plan 07c).
  5. Windows, from plan 19 on: `windows` (a hidden window for the icon and the end of the session), `clipboard` (a window that only
     gets messages: it hears of changes, reads, writes and makes pictures, while a paired device may use the clipboard) and `input` (it hears the mouse
     here while this computer is driven or a neighbour is open; the keyboard, too, while it is driven; and it has the hooks while the pointer is away). All sleep, and the daemon never waits for one without a limit; why they are three stands in plan 19, part 4.
  6. While something waits to be saved (settings, paired devices, what the desktop allowed, icons of notifications): one thread, `disk`, in
     `saving.rs`. It writes one file after the other and ends with the last one. For each file the newest state replaces what still waits, a deletion
     too; what the user did goes before what is only remembered. Only the request that needs a file on the disk waits for it: a right counts when it is
     saved, and our yes to a pairing goes out then, or our no if it cannot be saved. Taking a right away counts at once, and the answer says if it could not be saved. At its end the
     daemon waits up to 3 s for the rest. In a debug build a write of these on the daemon's own thread is an error.
  Nothing else may add a thread.
- **Async:** `tokio` with the `current_thread` runtime only. Enable only the tokio features a
  plan lists. Do no blocking work on the runtime thread. The blocking
  pool is only for exceptions 3 and 4.
- **No polling** where an event source exists. No timer ticks faster than once per second
  unless a plan says so. The planned exceptions: macOS has no clipboard-change event, so a
  500 ms pasteboard check runs while clipboard sync is on and a clipboard peer is connected
  (plan 03), as KDE Connect does; while another computer drives this Mac it runs every 100 ms, and
  once soon after that ends (plan 04c). And after a change, a program that uses `watch` hears of the next
  one 250 ms later at the earliest (plan 06a); without a change or a watcher this timer does not run.
- **Idle links are quiet.** No application-level pings. TCP keepalive detects dead peers with
  KDE Connect's settings: first probe after 30 s idle, then every 10 s, drop after 3 failed
  probes, plus `TCP_USER_TIMEOUT` 60 s on Linux. This follows TwinDesk's quiet links
  (`shared/quiet.js`).
  Only when the computer that we drive is silent, one timer asks our own system 3 s later whether anything was
  acknowledged since (`LinkMsg::Check`; Linux and macOS). If not, the link ends. The other system acknowledges also for a
  program that hangs.
  A link whose own address this computer does not have any more (Wi-Fi off, or a cable pulled, also when the Wi-Fi is in
  the same network) counts as not connected at once. It ends if the address is missing for about 11 s after the change,
  or at once when there is a new address or another way to the device.
- **After a change of the network** (an address, a route, an adapter; on Windows waking up, too, and then all links end at once) we look once when it was quiet for 1 s,
  and at most every 3 s (`Debounce`). Then every link is asked once whether the other side still knows it (`ask_after`: for a moment
  the keepalive starts after 1 s instead of 30). A "no" ends the link. Silence ends it as late as always, so a phone that sleeps or a slow
  network loses nothing. While data of ours waits for an answer the system does not ask, it sends that data again. And every paired device without a link is called.
  An adapter of a container or a VPN does not count, unless the user has entered addresses of his own (`announceTo` in `config.json`), as they can lie
  behind it. An address that the router renews does not count either. On Linux the kernel names the adapter of each event. Windows and macOS do not tell us, so there we wait for 3 more quiet
  seconds when our list of addresses is still the same, and then ask.
  A link always hears the device and its own end, also while the device takes nothing of what we write (`carry` in
  `link.rs`). What was said before the end gets one more second. The time limit for writing is as long as Linux waits by itself, so that
  a phone that sleeps for a while keeps its link; it runs only while something waits. A packet
  that was begun is finished, or the link ends with it. Steps of the mouse that wait next to each other become one.
- **Who calls whom.** A call is an announcement to this one address, and 0.3 s later a TCP connection of ours (`call_device`), because a device
  that believes in a dead link does not listen to announcements, but a new link with the right key takes the place of the old one.
  When the link of a paired device broke, we call at once and after about 2, 14, 38, 62 and 74 s, until it is back (`LOST_CALLS`). When the
  device ended it itself, or the link had lived for less than 2 s, our first call comes after 2 s. When we ended it, because somebody changed
  here what the device may do, we announce ourselves after 1.1 s, and the same calls follow until it is back: a device that has not noticed
  the end yet does not listen, and a firewall here can stop its own calls. We also call who is missing when the app opens; when something is copied, the computers that may get it, but
  no phone (on a Mac only while another device is connected that shares the clipboard: macOS does not tell of a copy, and nobody
  looks for one then); and when a file is to go to a device, that one. At most every 5 s each. Otherwise nobody is called, and nothing runs on a clock, with one
  exception (`missing.rs`): a break in the middle of the network can be over without anybody noticing. So a computer whose link broke
  and that is still missing after these calls gets one announcement by UDP every 2 minutes, after half an hour every 10. Not a phone,
  not one that said goodbye, not in another network, and not while everything is off; it goes on after that. All missing computers share one timer. While
  everybody is connected or nobody is missing there is none.
  Outside of our present networks nobody is called: a stranger can have the address there.
- **What others can see of a call.** The announcement has our name and our ID, as the one to the whole network has. The connection has the
  same, and does not say whom it is for: another network can have the same numbers, and there the address belongs to a stranger. We
  name the device only when it was heard from that address. If both sides call at once and one of them names the other, that call stays;
  else the one from the lower ID (`gives_way` in `calls.rs`). The caller of the other one ends it before it says who it is, so both sides
  keep the same call, however long each was on its way. While a computer is missing, somebody in the same network can see that a call follows
  when something is copied, at most every 5 s, but not what.
- **Lazy features.** Every feature except mDNS, the icon and its pop-ups about who goes and is back (`arrivals`, plan 18c) is off on a new
  install (without mDNS, computers do not find each other on networks that filter broadcasts; without the icon, a closed
  window would leave nothing to see). A feature runs only if at least one
  paired device may use it (plan 05c). One that is off starts no task, opens no socket and loads nothing heavy. This follows TwinDesk's
  `shared/test/lazy-features.js` rule.
- **Features, in three layers (plans 05 and 05c).** Every feature is listed once in
  `features.rs`. It can be:
  - left out of the build with its Cargo feature (saves size and code memory; official builds
    include all);
  - allowed by the user for each paired device, nothing at first (what no device may use costs no
    CPU and no allocated memory). Only `mdns`, `icon` and `arrivals` belong to no device (`global` in their
    row) and have a switch;
  - locked off by an administrator in a root-owned policy file. A policy can only turn
    features off.

  `Features::allows(device, feature)` is the only function that decides, for each packet both ways,
  each payload, the UDP lane, the lists of a link and what runs at all (`Features::config`). The
  choice is in the trust file of the device, and `set_allowed` in `app.rs` is the only place that
  changes it. A change closes the link of the device, so all that belongs to a link ends in the way
  it always does. Starting at login is a command and no feature: it only writes or deletes one file,
  and a policy does not lock it. For users: [features.md](features.md).

  A pause (`set_paused`, plan 06a) wins over every choice and forgets none: `allows` says no to
  everything, and each link starts again with only ping and the colour. It lasts over a restart. Only the icon
  stays, because its menu is the way back.

  The core cannot be switched off: identity, discovery broadcast, links, pairing and the
  control socket. Payload transfer is built when a feature that uses it is built.
  Received files go to Downloads or the folder that the user chose, and nowhere else. Everything in a folder that is
  sent or received is reached through open folders and never through a link: `files/dir.rs`, and `files/windows_dir.rs` on Windows.
- **Direction of the imports.** `daemon.rs` starts and stops everything. `control/` answers the
  commands of the control socket. `app.rs` holds the state that both use, and changes it. These three
  import the feature modules. A feature module (`clipboard`, `files`, `kvm`, `mdns`, `notify`,
  `icon`, `screen`) never imports `daemon`, `app` or `control`. What both sides need is in a small file of its
  own, like `memory.rs`. `tray.rs`, `dropped.rs` and `files_say.rs` only make what the icon and its pop-ups say, out of what `app.rs`, `files` and
  `kvm` know.
- **Command-line parsing** by hand over `std::env::args`. No `clap`.
- **Logging:** `log` plus a small logger of our own (`logger.rs`), to stderr. What is told is in the environment variable
  `DESKWEAVE_LOG`, default `info`: `off`, `error`, `warn`, `info`, `debug` or `trace`, for all or for the beginning of a
  module's path, with a comma between them, such as `info,deskweave::link=debug`. The longest path that fits counts.
  Control characters in a message are written as `\n` or `\u{1b}`: some text is from other devices.
  A message is cut after 2000 characters.
  Messages of the input crates that can hold typed keys are always left out. `WAYLAND_DEBUG=1` and `REIS_DEBUG=1` are
  switches of the libraries themselves, and they do show typed keys: never set them for `deskweaved`.
- On Windows the daemon has no console. If nobody reads what it says, it writes that to `deskweaved.log` in its data
  folder, which only the user can open: at most 4 MB, new at each start. The one before is kept as `deskweaved.old.log`,
  so that the reason of a crash can still be read.
- **Serialisation:** `serde` and `serde_json` only. Config files are JSON.
- **Errors**, in new code: `Refusal` or `Reason` for what a person will read, a plain enum where the code decides by it, `String` only
  for what goes to the log. No `anyhow` or `thiserror`.
- Any new dependency must appear in the plan of the task that adds it, with its exact version
  and features.

## 6. Local control: the control socket

- A Unix socket: `ctl.sock` in the runtime folder (section 7). The folder is `0700` and the
  socket `0600`, so only the same user can connect.
- On Windows a named pipe with the user's ID in its name, which only that user can open. The command and the window
  first check that it belongs to the same user.
- Newline-delimited JSON. Each request has an `id` and a `cmd`, and `args` with what the command takes. Each response echoes the `id` and has
  `ok`, and `result` or `error` (`code`, `message`, [`why`]).
- One running daemon per user: a new daemon that can connect to an existing socket exits.
- All commands stand in the table below. The plans say why each one is as it is. This is also where TwinDesk's Local API
  ends up.
- `{"id": 1, "cmd": "watch"}` turns a connection into one that only tells of changes: lines such as
  `{"changed": ["devices", "files"]}`, never a name, a path or a text. The watcher then asks for
  what it wants with a connection of its own. At most four programs can watch, one of them as the
  window (`"window": true`). A module calls `mark` in `changes.rs` where its state changes; whatever
  ends only by time needs its own one-shot mark.
- An error, and a problem in a status, can have a `why` beside its text: one word of the list in
  `docs/plan/06-window.md`, for programs that have words of their own. An unknown word, topic or
  field is ignored.
- `clipboard` with `"show": true` gives the text that was copied last, if a device sent it and
  nothing was copied since. A text or link that somebody shared is in `files` and `files-text`. No
  other answer, no log and no watcher's line has copied text.
- `clipboard-picture` does the same for a picture. Its answer has `last`, as in `clipboard`, and `bytes`: so many bytes
  of PNG follow the line, or 0 if there is nothing to show. The daemon unpacks nothing and keeps no copy: it reads the
  clipboard once more if another program has the picture by then. The window asks only while the page of that device is
  open, for one at a time, and once more if the room for it changes. It makes the picture small row by row as it comes
  in, and refuses more than 40 million pixels. An older daemon does not know the command; then the window says
  "Picture".

**All commands.** `control/mod.rs` hands them out. In brackets is what may be left out. A command whose feature is not built
in says so; `front` and `screen` are unknown then. Where something is changed but could not be saved, the answer has a `warning`, too. Only the answers of
`status` and `screen` are structs so far (`Status` and `ScreenStatus` in `deskweave-core/src/ipc.rs`); for the others the code that is named counts.

| Command | What it takes | What it does, and answers with |
|---|---|---|
| `status` | | this computer, its addresses, and what runs |
| `shutdown` | | ends the daemon: `stopping` |
| `watch` | [`window`] | tells of changes, see above |
| `devices` | | `devices`, all that are paired or connected (`device_json` in `devices.rs`; `ready` for those that know the number), `paused`, and `number`: `null` while the page is closed, else `shows`, `wrong`, `stopped`, `from`, `aside` (who was left out). With the feature `screen` also `gone`, a note for each computer that had looked at this screen and ended the pair: `id`, `name`, `lastLook`, `lastLookFor`, `looks` (also in each of `devices`: for each day when its first look began, and how many there were) |
| `number` | `do`: `open` [`show`], `close`, `show`, `new`, `aside` `id`, `back` `id`, `type` `id` `number` | the page for the number, open for as long as the connection that opened it lives, which then has no time limit. `type` goes on a connection of its own, not on the one that holds the page, so that the end of the page ends the try; it answers when its one try is over: `paired`, or refused with `why` `wrong`, `busy`, `gone`, `closed`, `stopped` or `not_saved` |
| `connect` | `address`, with the port | calls it: `connected`, `id` |
| `refresh` | | looks for devices: `announced`, to how many addresses |
| `pair` | `id`, [`confirm`], [`code`] | asks the device to pair: `pair_state`, `verification`. Refused for one that knows the number |
| `accept`, `reject`, `unpair` | `id`, [`code`] | `pair_state`. With the `code` that the user saw, a yes cannot count for another request that came meanwhile |
| `ping` | `id`, [`code`] | `sent` |
| `device` | `id`, [`label`], [`colour`] | how the user calls it, and its colour here: the device |
| `allow`, `deny` | `id`, `features`: a list of words | what this device may use: the device, and `notThere`, what it does not allow itself yet |
| `features` | | all features, and which device may use them (`list` in `features.rs`) |
| `setup` | `id`, `do`: `take`, `choose` (`things`, `way`), `page` (`page`), `ask`, `done` | for 10 minutes after a pairing by the number: chooses for both computers. `ask`: the page before the question of the system was read. Refused with `over` or `not_here`. The answer is the `setup` that each device has in `devices` |
| `feature` | `id`, `on` | turns a global feature on or off, or takes another one from every device: as `features` |
| `pause` | `on` | `paused` |
| `settings` | nothing or one of `name`, `colour`, `look`, `folder`, `icon`, `startAtLogin`, `loginAsked` (only `true`) | all settings (`control/settings.rs`) |
| `clipboard` | [`sendConcealed`], [`show`] | the state of the clipboard, and with `show` its `text` |
| `clipboard-picture` | | `last`, `bytes`, and then the picture, see above |
| `kvm` | nothing or one of `place` (`device`, `edge`), `unplace`, `places` | who drives whom, and where the computers stand (`control/kvm.rs`) |
| `files` | [`cancel`: a number], [`folder`] | the transfers (`status` in `files/mod.rs`) |
| `files-text` | | `text`, that a device shared last |
| `send` | `id`, [`paths`], [`urls`], [`wait`] | `transfer`, its number. `wait`: true if the program says how it ends, false if it hears nothing of it. Else a pop-up does, unless the app is in front |
| `front` | `on` | whether the app is in front. Then no pop-up says what became of files |
| `notifications` | nothing or one of `peek`, `dismiss`, `action`, `reply` | the list (`status` in `notify/mod.rs`) |
| `screen` | nothing or `do`: `ask` (`id`, `scale`, `dark`, `words`), `shown`, `once`, `always`, `no`, `close` (each with `id` and `number`; `close` ends what this computer sees), `stop` (`id`: that one sees this screen no longer), `forget` (`id`), or `read` (`id`, and `number` is the `lastLook` of the note: it is deleted) | who sees this screen, or whose screen this computer sees (`ScreenStatus` in `deskweave-core/src/ipc.rs`). Only with the feature `screen`, and only the app uses it |

**`setup` in `devices`** is null, or how it stands with choosing for both, all seen from the computer that answers:

| Field | What |
|---|---|
| `asks_here` | this computer chooses |
| `page` | the page that the one that chooses shows |
| `on`, `way` | what is on at both, and which way: `to` is from here to there |
| `locked`, `cannot` | what one of the two may not, or is not able to do. `place` in `locked`: where the other one stands cannot be chosen here |
| `here`, `there` | `asks`: null, or the question of the system that is next; `desktop`; `refused` |
| `seconds` | what is left of the 10 minutes |
| `waits` | the last choice is not done at both yet. A question of the system is no reason for that. Offer "Done" only when it is false; `setup` with `done` before that ends it as soon as the choice is done. If the other computer chooses anew before that, `setup` comes back with `ended` `done` |
| `ended` | null, `done`, `over` or `changed`. It stays until `setup` with `done` here, so that the app can show it also later |

## 7. Files and folders

| | Linux | macOS | Windows |
|---|---|---|---|
| Config | `$XDG_CONFIG_HOME/deskweave`, else `~/.config/deskweave` | `~/Library/Application Support/deskweave` | `%LOCALAPPDATA%\deskweave` |
| Data (keys, trust) | `$XDG_DATA_HOME/deskweave`, else `~/.local/share/deskweave` | `~/Library/Application Support/deskweave` | `%LOCALAPPDATA%\deskweave` |
| Runtime (socket) | `$XDG_RUNTIME_DIR/deskweave` (must be set) | `$TMPDIR/deskweave` | the pipe `\\.\pipe\deskweave-<SID of the user>` |

Builds for tests can be told another folder for each of the three, and tests always do that. Paths are worked out by
hand in `deskweave-core::paths`; no `dirs` crate.

## 8. Chosen libraries by area

The milestone that first needs a library pins its exact version. These are the decisions.

| Area | Choice | Notes |
|---|---|---|
| TLS | `rustls` 0.23 + `ring`, `tokio-rustls`, `x509-cert` | Section 4.2 |
| The number | `curve25519-dalek` 5.1.1 without its default features, with `zeroize`, and `zeroize` | Only ristretto255 for CPace; SHA-512, HMAC and the random bytes come from `ring`. Not older: RUSTSEC-2026-0620 is repaired in 5.1.0 (plan 23a) |
| mDNS | our own (`mdns.rs`), with `simple-dns` for the packets (plan 02b) | `mdns-sd` runs its own thread, which breaks the one-thread daemon. |
| X.509 parsing | `rustls`, `x509-cert` | Public key from what rustls checks the signature with, subject CN with `x509-cert`; for pinning and the verification code |
| Input capture and emulation | our own everywhere: on Wayland `zbus` and `reis` for GNOME and KDE, `wayland-client` with a virtual pointer and keyboard for sway and the like (plans 04e, 04f, 04g); `x11rb` on X11; `core-graphics` on macOS; `SendInput`, raw input and hooks on Windows, through `windows-sys` (plan 19) | X11 capture is missing upstream, so it is our own, with XFixes barriers and XInput 2 (plan 04b). |
| Clipboard | Own backends on the daemon thread: `x11rb` (XFixes), `wayland-client` with ext/wlr data-control, `objc2-app-kit` on macOS. On Windows the calls of the system on a second thread, and `png` for bitmaps (plan 19) | `arboard` and `wl-clipboard-rs` start threads. GNOME's Mutter has no data-control, so GNOME uses the X11 backend through XWayland (plan 03). |
| Notifications | our own connection to the session bus with the messages of `zbus` (plan 08), straight to `org.freedesktop.Notifications` (Linux); none on macOS and Windows yet: there only the list in the app | One version for the portals, the icon and this. `notify-rust` needs another one, so two D-Bus stacks, and pretends to be another app on macOS (plan 08). |
| Tray | our own `org.kde.StatusNotifierItem` and `com.canonical.dbusmenu` over `zbus` on Linux (plan 06d) | Inside `deskweaved`, on its thread. Can be turned off. `tray-icon` and `ksni` would bring a thread and more crates. On Windows `Shell_NotifyIconW`, from a hidden window on a second thread (plan 19). On a Mac `NSStatusItem` in a program of its own, because AppKit alone needs more memory than the daemon (plan 18b). |
| Settings window | Slint, software renderer | Fallback if Intel macOS breaks: iced with tiny-skia. On a Mac its picture stands in memory that the graphics card reads (`vendor/i-slint-backend-winit/renderer/layer.rs`), so only what changes is drawn |
| Screen capture | `x11rb` (X11), `wayland-client` (sway and the like), the portal over `zbus` with PipeWire loaded at runtime (GNOME, KDE), ScreenCaptureKit through `objc2` (macOS), Windows.Graphics.Capture | Plan 11 |
| Pictures of a screen | our own changed tiles without loss, `lz4_flex` (not 1.0.0, which is a few days old; at least the version with the repair of RUSTSEC-2026-0041) | Text stays exact, and there is no system library. H.264 only by the graphics card and later; none in software, no FFmpeg (plan 11) |
| Way of the pictures | QUIC with `quinn`, `rustls` and `ring` | Heals losses where TCP stands still. Only in `deskweave-media`. `str0m` was the slowest in a trial and adds 3.4 MB (plan 11) |
| Showing a screen | `winit` + `softbuffer`, on a Mac a layer of our own | A fifth of the processor time of Slint (plan 11) |
| Audio | `cpal` + `opus` | |
| Phone screen and apps | `adb_client` + bundled, pinned `scrcpy-server`; bundled `adb` only for wireless-debugging pairing | |

## 9. Budgets (checked in CI)

`scripts/budget.sh` measures every build on Linux and on Intel macOS and fails CI when a number
goes over. In the full run it does so on Apple silicon, too, with limits of its own. `scripts/budget.ps1` does it on Windows. The numbers live only in these two scripts, those of the packages in `scripts/package-linux.sh`, `scripts/mac-app.sh` and `scripts/windows-installer.ps1`, and the one of `deskweave-media` for a Mac in `ci.yml`. Each plan says whether it changes them. A
budget is raised only by the architect, in the plan, with the reason.

What only the development and the tests need is never in a program that people get: it exists only with
`debug_assertions`, and `scripts/shipped.py` looks into each finished program for it.

What it measures: stripped binary size, memory (RSS) after 10 s idle, CPU time used over 30 s
idle, and on Linux the thread count and the memory the daemon allocated itself (`RssAnon`). That
last one is the strict limit. Total RSS also counts code pages, which the system shares and can
drop, and varies from run to run; its limit is a backstop. Memory, CPU time and threads are
measured idle, with clipboard sync, files or notifications on, on Linux also with receiving input on, and with a
neighbour to drive, and on macOS with the icon.
The smallest build (`--no-default-features`) has its own, tighter limits. Beside it the size of `deskweave-media` is checked.

The window has a build profile (`--profile window`) and limits of its own
(`scripts/budget.sh target/window window`): size, memory (PSS) with the
daemon running, CPU time to start, CPU time and wakeups at rest, wakeups after a copy, CPU time while files are sent (with made-up devices), and that closing it ends the program. On macOS only
the size and the memory (footprint) count.

On Windows the same is measured for the daemon, the command and the window: size, memory (all of it, and what
only the daemon uses) and CPU time at rest. Windows counts that time in steps of 16 ms. The icon needs libraries of
Windows for windows and the shell, so with it on (as on a new install) the daemon may use more than with it off: those
libraries are loaded at the first use (plan 19). While a paired device may use the clipboard, the limits lie between the
two: its window needs one of these libraries, but not the shell. A picture
that came from another device and that a program here has pasted as a bitmap stays in the memory of the daemon until somebody
copies something else, because Windows keeps it there: 33 MB for a 4K screen, 160 MB at most.

Long-term targets the budgets move toward: daemon idle under 10 MB on Linux and 25 MB on macOS;
settings window under 30 MB; no process at all for pictures while no session runs.

## 10. Testing

| Kind | Where | Runs in CI |
|---|---|---|
| Unit tests | next to the code | Linux, macOS Intel and Windows; Apple Silicon and Windows on ARM after a merge |
| The window, drawn | `crates/deskweave-ui/tests/drawn.rs`: every situation in light and dark at each width, without a display; the pictures are an artifact of the pull request | Linux, macOS Intel and Windows |
| The window with a real daemon | `crates/deskweave-ui/src/real.rs` (Linux) and `windows_real.rs`: starting, pairing, settings, and a daemon that ends or hangs. `mac_real.rs`: all pages from the start to a file that goes over, also where macOS has to allow the control first | Linux, macOS Intel and Windows |
| Integration tests | `crates/*/tests/`, starting real binaries with separate temp folders and loopback ports | the same systems; on Windows with `scripts/windows-tests.ps1`, for what is built there so far |
| Protocol fixtures | our own vectors of the input lane, and keys, a certificate and a picture for tests, under `crates/deskweave/tests/fixtures/` | yes |
| Desktop input and clipboard | Xvfb, and sway with `WLR_BACKENDS=headless`; on Windows being driven and driving on the desktop of the machine (`tests/kvm/windows*.rs`) | Linux and Windows |
| A real GNOME | `scripts/gnome-desktop-test.sh`: GNOME Shell without a screen; the bare pointer crosses, also while the other computer controls this one; a held window stays at home | Linux (`ubuntu-24.04`, GNOME 46), if a change can matter there (`scripts/ci_plan.py`). The newest GNOME and sway (`scripts/newest-desktops.sh`), if these tests change, and in a full run |
| A real KDE | `scripts/kde-desktop-test.sh`: KWin without a screen, in a container; the height both ways, a no that stays one, a part of KDE that ends, the keys of KDE, and a hand here while the other computer controls this one | Linux (`ubuntu-24.04`, Plasma 6.8 of Fedora 45, and Plasma 5.27), in the same job |
| Lock screens of X11 | `scripts/x11-lockers.sh`: the ones that people have get the input, and nothing behind them is seen | Linux, as the newest GNOME and sway |
| KDE Connect interop | stock `kdeconnectd` from Ubuntu 26.04 packages (KDE Connect 25.12, protocol 8) under `dbus-run-session`; and KDE Connect for Android in an emulator (`scripts/interop-android.sh`), which downloads that app | Linux (`ubuntu-26.04`; the emulator on `ubuntu-24.04`) |
| Linux packages | `scripts/try-package.sh`: install, start, update while it runs and remove, in clean containers. Only installing uses the internet, for the libraries of the system | Ubuntu 22.04 and Fedora; seven systems for a release (`release.yml`) |
| Disk image for the Mac | `scripts/try-mac-image.sh`: open it, copy the app, its signature and parts, start and end it; from the image no daemon starts | macOS Intel; for a release also macOS 15 and Apple silicon |
| Installer for Windows | `scripts/try-windows.ps1`: install, update while it runs, remove; a file in use, a service that hangs, a cut-off update, a full disk, started twice; pictures of its pages | Windows; for a release also with a higher version of the same programs |
| Real hardware (two machines, Wayland prompts, phone) | manual checklist per milestone | later, by the owner |

Tests never use the internet, never need hardware, and never sleep more than 2 s in total
unless the plan says so.

## 11. Licence

GPL-3.0-only, because parts still derive from TwinDesk (GPL-3.0-only), and the app uses Slint under that licence. Parts of `pairing.rs`, `limits.rs`, `discovery.rs` and `link.rs` derive from KDE Connect (GPL-2.0-only OR GPL-3.0-only OR LicenseRef-KDE-Accepted-GPL). A file that derives from another program names it below its first line. New code is our own (`AGENTS.md`, issue #59). Every source file starts with
`// SPDX-License-Identifier: GPL-3.0-only`. `deny.toml` keeps every dependency on a licence
compatible with that. The window's font is under the SIL Open Font License; its source and licence
stand in `crates/deskweave-ui/ui/font-license.txt`, which must go along with every package. `vendor/`
holds changed copies of other people's packages, each with its licence and the reason.

## 12. Known limitations

- **A firewall that blocks incoming connections** stops images and files that this computer sends,
  because the receiver connects to the sender (KDE Connect's protocol). Seen with the firewall of
  macOS: the TCP connection opens, but `deskweaved` never gets it. By decision there is no way
  around it; `deskweave clipboard` names the firewall as a possible reason on both computers.
- **A desktop that hangs while another computer controls it** (tried with a stopped X server, sway, GNOME Shell and KWin; Windows: plan 19):

  | | What was typed meanwhile | What was held |
  |---|---|---|
  | GNOME, KDE, sway and the like (plan 04f) | under 5 s: all of it arrives later, in order. After 5 s the pointer goes back to the other computer, and what was typed since the start may be lost | is let go when the desktop goes on |
  | Windows, a program that listens to the mouse or the keyboard and is slow or hangs | under 5 s: all of it arrives later, in order. What waited 5 s here, from when Weave read it, is lost with all behind it, and the pointer goes back to the other computer | is let go then |
  | X11 | Weave waits with it, and all of it arrives later | is let go then |
- **After a lock of GNOME** a computer can be controlled again from the next crossing on (`kvm/again.rs`, plan 04f, step 2). The desktop does not say why it ended the control, so Weave asks it for
  0.7 s whether the screen is locked. If it is not, somebody stopped it, and it stays off until `be-controlled` is allowed again or Weave starts again; the same where nobody can tell, and if the
  part of the desktop behind the portal crashes.
  From 51 on the capture, which finds the edge and drives other computers, follows the same rule, but it begins again as soon as the screen is unlocked (plan 04e, part 3). If the whole portal
  ended, which nobody stops by hand, it begins again after 1, 2, 4 and 8 s, on KDE too, but only with a saved permission; then it stays off. After a minute without an end, or when a person turns it on or allows it again, it counts anew. Its permission
  lies in `capture.token` in the data folder, only for the user, and is forgotten when neither `control` nor `be-controlled` is allowed any more; the one to be controlled (`kvm-restore-token`) goes with `be-controlled`. A pause keeps both. On older versions GNOME asks for it again after each lock.
  Two limits: who stops the control and locks the screen within 0.7 s after that gets it back after the unlock, because both ends look the same. And who comes over the edge in the first moment after
  a lock (0.3 s at most), before Weave knows of it, gets the pointer back only after 1 s.
  KDE does not end the control at a lock: what comes then goes to its lock screen, as from a real keyboard.
- **sway, labwc, Hyprland and the like ask nobody** (`kvm/virtual_input.rs`, plan 04f, step 3): each program of the user may move the pointer and type there, and so may Weave.
  So the right `be-controlled` is the only gate. A new device does not have it: until somebody gives it on this computer, Weave does not even connect to the desktop for this, and nothing that such
  a device sends moves or types anything. When it is taken away, all that is held is let go. A desktop without `zwlr_virtual_pointer_manager_v1` and `zwp_virtual_keyboard_manager_v1`, and without a
  portal for it, cannot be controlled, and the app says that ("Not possible on this desktop").
- **Controlling another computer from sway, labwc and the like** (`kvm/edge_strips.rs`, plan 04g, step 3): a see-through strip, one pixel thick, lies along each edge that leads to a computer. At a touch it only counts how
  far the hand pushes; the keyboard stays with the program that has it, unless a key has to be held to cross. The desktop gives us the mouse and the keyboard at the crossing only, and takes them back from a program that ends, in whatever way.
  **If Weave hangs meanwhile, the system ends it after 30 s** (`alarm`), as these desktops have no keys that end this. It writes no line about it, and nothing starts it again but the person or the next login. One that somebody has stopped (`SIGSTOP`) is ended only when it goes on.
  - Where another program has the keyboard for itself, such as an open menu, sway from 1.10 on does not give it to us. The pointer comes back after a second, and the app says why.
  - sway 1.9 does not let a strip hold the pointer. So the strip grows over its screen, and the pointer moves on it, unseen: it comes home where it has got to meanwhile. It is home as soon as it gets to a second screen, or to a strip at another edge.
  - What is done at the edge without a push is for the program under the strip. The strip lets the pointer through for a moment, and we give the click or the wheel on. Hyprland does not look again under a
    pointer that rests, so there it would come back to the strip. Weave asks after the first one whether the pointer has left, and from then on takes the strips away for it. As a held button would be lost with its
    strip, all of it is given on when the last button is up. If the screen locks meanwhile, the lock screen gets that click.
  - At a lock sway takes back everything itself. labwc 0.7 and 0.8 first say that the strip is not shown any more, and that counts. labwc 0.20 says nothing until the lock screen has its first picture,
    some milliseconds later.
  - Where a key has to be held to cross, a push without it takes the keyboard for some hundredths of a second. A key typed just then gets lost.
  - A notification that lies on the edge covers the strip there. Beside it the pointer crosses.
  What is typed goes to a lock screen, too, as from a real keyboard. Another keymap is followed, but of several layouts in one keymap the first one is used: these protocols do not tell which one is on. On a Japanese keyboard, where Caps Lock is Shift and that key, it cannot be switched from the other computer. Nor do they tell Num Lock:
  until it is pressed on the other computer, the keypad sends arrows. If Weave is killed (`SIGKILL`) with a mouse button held, the button can stay pressed.
  The same if the right is taken away while the desktop stands still for longer than 2 s; what its socket has already still arrives if it goes on sooner. When the desktop ends, the app
  says so, and it stays off until `be-controlled` is allowed again or Weave starts.
- **GNOME 46 can crash** at a new keyboard map after a session that captured the input has ended, by a lock or with Weave, until the user logs out: when a layout is added
  or removed, or an option changes, and at the change to a fourth layout and back, but not between two or three. While the session is open it is safe, and after a lock also
  if only the permission to be controlled was in use. No order of our calls prevents it. That is an error of GNOME, with any program that captures through its portal;
  48, 50 and 51 do not have it (plan 04f).
  It can also crash when a screen goes or moves and the pointer's place is on no screen any more, if the pointer is on another computer then or was there before; after a
  screen has gone, at the next window that opens. Weave's own question would be one, so it comes 10 s after somebody uses the mouse or the keyboard again (`Wait` in
  `edge_portal.rs`), with the edges off meanwhile. Weave cannot always prevent the crash: not if only a key is pressed, or if another program opens a window first.
- **Driving another computer (plan 04b):**
  - **How high the pointer goes over** is a number from 0 to 1 along the whole desktop, all screens together (`position` in `crossing.rs`), both ways.
    With our own capture on GNOME and KDE the portal tells it, and takes the place to come home to. On sway, labwc, KDE 5.27 and
    the like our strip tells it, too, but the pointer comes home where it left.
    GNOME has a line of its own at the right edge beside its top bar (33 px), which stops the pointer, and where several lines lie at one place it takes any
    one of them, for as long as they are there. So in about half of the cases nothing goes over beside the bar, anew each time that Weave begins to use the
    permission, as when a computer connects: push a bit lower. Do not lay our line there many times to have more luck. With 128 of them it went over in all but 1 of 130 cases, but when a
    screen goes while the pointer is away, GNOME 51 leaves the pointer where that screen was. On its way back it has to pass our lines, and each one takes it
    anew: 1285 touches in 2.4 seconds, and it never got through. With one line it is one touch. At the left edge the "Hot Corner" of GNOME has such a line, too, and in about half of the cases the pointer does not go over beside the
    top bar there; often the overview opens. Below the top bar it always goes over, or turn off
    "Hot Corner" in GNOME's settings (Multitasking).
  - On Wayland, keys that are held when control returns go to the program in front, because input
    cannot be held back after the capture ends.
  - Caps Lock becomes the same at a crossing only where the system tells and takes it: a computer with X11 or a Mac
    tells it, one with X11, Windows, or sway and the like follows. A driven Mac follows for what is typed from there; its own light stays
    as it is. GNOME and KDE on Wayland do not.
  - On Wayland, a driven computer sees its own mouse only at an edge, and its keyboard not at all. Using
    them does not take control back, as it does on X11; a push against an edge that leads to a computer does
    (`docs/plan/04b-kvm-capture-linux.md`, "A hand at a driven computer"). The desktop does not say whose
    motion it is, so a push counts only when nothing was injected for 250 ms. If the other computer never stops, a touch of the
    edge begins a look: what it sends waits, and what still moves after 250 ms is a hand here, which ends the control. A look
    without a hand is over after 40 ms, and the next one comes 300 ms after it began at the earliest. Tried on GNOME 46 and 51,
    on sway and on KDE 6.8.
  - On GNOME and KDE the edge takes the whole input when the pointer touches it, and only so Weave learns of a push. It gives it back
    when the hand stops: at the first touch at once, and during a push after twice the time between two motions (10 to 60 ms,
    `hold` in `wayland_capture.rs`). What was pushed counts on for 0.6 s. With more than 60 ms between all motions nothing goes over; a slow mouse has
    8 ms. The first key or step of the wheel in the middle of a push is lost. A button that is pressed there does nothing until it is let go,
    for 3 s at most.
  - In a top corner (`in_top_corner` in `crossing.rs`) a push has to last 0.4 s instead of 0.15, so that a hand that throws the pointer at the button that
    closes a program stays here. Not on the way home, and not for files. On sway and its like the strip tells where the pointer is.
    GNOME and KDE tell where it touched the edge and hold it there; what the hand moves along the edge meanwhile is added (`slides` in `edge_portal.rs`), and there it is
    given back. KDE names a place that is one motion too far, sends this motion then, and can name one beyond the screen (seen with 6.8).
    On GNOME a move that GNOME made itself, as when the pointer is given back, comes as the first motion of what the edge takes next, and is
    not counted. What the hand did up to there is in the place that GNOME names, except for what went beyond the edge.
  - Who has to stay out after a hand here ended the control, and how long, is decided in one place for all systems (`Sending::refuses`, for each
    computer on its own). It goes only by how soon the hand has to do it again, and by how short the
    visit was, as Wayland does not tell whether the hand still moves. A wait is a
    time that is looked at when the other computer comes, so nothing wakes up for it.
  - **Without the portals of GNOME and KDE and without a layer shell there is no way over the edge from Wayland:** Weston, Cage, GameScope, GNOME 45 and
    47, and each GNOME with a Weave that was built without `kvm-portal`. The app says "Not possible on this desktop". Another computer may still control it.
  - On Wayland the desktop does not say that a mouse button is held when the pointer comes to the
    edge. On GNOME, Weave asks XWayland, but only if that runs already: with a file or a text
    that is dragged, or with anything held in an X11 program, the pointer does not cross. On GNOME
    46 to 50 a window that is moved, marking text and a scroll bar stay at home, too: for a moment
    there is a see-through X11 window along the edge, which only a pointer without a button gets
    into (`docs/plan/04e-own-capture.md`). An open menu counts as a held button there.
    Files that are dragged can cross on these versions, once a device may get them: when the push is
    complete, the same kind of short X11 connection reads their list, and an Escape from here ends the
    drag (`docs/plan/07c-drag.md`). There is no such connection without a push.
  - What crosses all the same comes back when the button is let go: anything held while XWayland
    does not run, and a window, marking or a scroll bar on other versions of GNOME. Home has missed
    that release, and gets it again through what injects input. **So this needs a device that may
    control this computer** (`be-controlled`). Without one, what is let go at the edge can hang on
    the pointer until the next click. If XWayland does not answer within 50 ms, the pointer stays
    here at this push, and for the next 5 seconds it crosses without asking.
  - On KDE Plasma 6 a held button is not noticed: the pointer crosses with it. When it is let go, the pointer comes home, and the same repair as on GNOME lets it
    go there, too. Without the right to inject, what is held hangs at home until the next click, text or a file until Escape. On sway, labwc and the like, and on KDE 5.27, the desktop keeps the pointer while a button is held, so it does not cross.
  - On X11 a pointer that reports places instead of motion (a tablet, the mouse of a virtual
    machine) never crosses.
  - On X11 the pointer comes home when the screen locks, and the lock screen gets the grab. X11 has no message for this, so Weave goes
    by three signs, and only while this computer drives another one: KDE says on the session bus that it is about to lock
    (needs `kvm-portal`); a program makes or shows a window over a whole screen without the window manager (i3lock, slock, xsecurelock);
    or it takes the focus from every window (xscreensaver and the lock screens of Cinnamon, MATE and Xfce, after 1 to 8 s). Then the
    pointer stays at home for 2 s, and as long as such a window is there. One that lets every click through, as a program that draws on
    the screen has it (gromit-mpx), does not count. When a push fails because of such a window, `deskweave status` says so until it goes, and the app for at most 10 minutes.
    - GNOME on X11 gives no sign in time, and does not lock while the pointer is at another computer. Nor do xtrlock, and xsecurelock with `XSECURELOCK_COMPOSITE_OBSCURER=0`. Bring the pointer
      home before you leave.
    - KDE tries for less than 0.1 s, so on a very busy computer it may be too late. A window that opens and closes several times a second can
      keep the lock screens that take the focus from being noticed.
    - Other programs can look like a lock screen: those that choose a part of the screen for a picture (flameshot, maim, xfce4-screenshooter),
      gromit-mpx, a game or a wallpaper that opens over the whole screen without the window manager, or a new window manager. Then the pointer
      comes home, and cannot leave as long as the window is there.
    - While driving, none of this waits for an answer of the X server, as any program can hold it. Going over and coming home does wait, and
      so does Weave when a screen or a mouse is plugged in.
  - On GNOME and KDE every change of the screens, and every change of the edge a driven computer is
    entered through, can bring the permission dialog again, as it needs a new portal session. Not
    on GNOME from 50 on and on KDE Plasma 6, where the edges can be set again (`docs/plan/04e-own-capture.md`).
    **On GNOME 45 and 47 watching the edges is not possible** (plan 04g, step 2): 47 stands still when a second session begins. A GNOME that is newer than all that were tried is taken for the newest one.
    **Before GNOME 48** (tried on 46) a keyboard that comes anew is another layout, and the session goes on (a pointer that is away comes home, because the new keyboard says nothing before the next crossing); only a pointer that comes anew is another screen.
    A session that is not needed any more is turned off (`Disable`) and not closed, and its connection stays until GNOME ends it, as at a lock, so that the layout can be changed
    then. GNOME says a moment before that the capture is off, and that alone ends nothing. It cannot be used again. Each new one needs a yes of the user, so there are few: at most 28 KiB each here. While nobody is there the capture stays open: it shows no sign. Its edges stay set, too:
    after a list without edges a session takes nothing any more, also when they are set again (tried on 46, 0 of 30).
    On GNOME 51 a file or a text that is dragged to the edge can hang until the next click, with every way that was tried (`docs/plan/04g-own-capture-everywhere.md`).
  - **KDE Plasma 6 has our own capture** (plan 04g, step 1), through the same portal as GNOME. Plasma 6.3 does not say which edge the pointer touched, so it is the nearest one.
    Only a KDE whose portal has no such part at all (5.27) gets strips along the edges, as sway does (below), and nobody is asked. After a no, or when the portal is silent or gone, nothing else is tried.
    Weave listens to `org.freedesktop.ScreenSaver`: when KDE locks, also by itself, the input goes home, and pushes count again after the unlock. The state is asked for when all else is open, and when that name gets a new owner (KWin has started anew), all is opened again. Who controls the locked computer from another one gets back through the edge as always.
  - On GNOME up to 50 and on KDE with version 1 of the InputCapture portal the permission is asked again each time sending is turned on or Weave
    starts. From GNOME 51 on, and on KDE with version 2 of the portal, it is saved (plan 04e, part 3). On KDE (tried on 6.8.4) only if the user ticks the box in the question, which starts without a tick. A yes without
    the tick is not kept as a no: another computer that controls this one still gets a way home, after the desktop has asked again.
  - On KDE a no is the answer 1 (tried on 6.7.4 and 6.8.4). The answer 2 means that KWin or KDE's part of the portal has ended. It costs no permission, and with one the opening is tried again up to five times, two seconds
    apart. Without one it is not, as each try would ask the user.
  - Touchpad gestures with three and four fingers stay on the computer with the touchpad: the
    InputCapture portal has no gestures (plan 04d).
