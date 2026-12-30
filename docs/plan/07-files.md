# 07: Files

Revision 3: gate 0 passed after two rounds. All findings are applied.

> **Built.** Later came whole folders ([07d](07d-folders.md)), dragging ([07c](07c-drag.md)), the app and its pop-ups
> ([06](06-window.md), [21](21-the-app-tells.md)), and between two computers with Weave "arrived" and going on after a break
> ([22](22-files-arrive.md)).

## Goal

Send files, and links, between paired devices: phone to computer, computer to phone, computer to
computer. It uses KDE Connect's own share packets, so the stock Android app works unchanged.

Five small PRs, one after the other, because all change `daemon.rs`, `payload.rs` or the CLI:
- **07a, receiving:** (1) `payload.rs`: `dial` and `u64` sizes, no change in behaviour, image tests
  untouched; (2) receiving files: progress, cancel, the receive folder; (3) links and text.
- **07b, sending:** (1) `deskweave send` with several files; (2) the file managers' "Send to" menus.

Both need plan 05 (05a and 05b) merged. Neither needs 04b.

**Not in this task:**
- **Whole folders, and dragging across the edge.** KDE Connect has no folder transfer, so folders have a plan of
  their own, `07d-folders.md`. The drag needs the capture side (04b, 04c) and carries folders: 07c.
- **Sending to a device that is away** (TwinDesk's outbox, and the 30 s its menus wait) and pausing.
  `send` fails at once.
- **Copied files on the clipboard.** `kdeconnect.clipboard.file` still takes only images (03b).
- **Notifications and windows** ("file received", "open"). They come with plans 06 and 08. Until
  then `deskweave files` shows what arrived.
- **Parallel ranges and checksums** (TwinDesk's fx2). TLS already protects the bytes, and one
  stream fills a home network.

## References

**KDE Connect decides the protocol.** Read at these commits:
- kdeconnect-kde `86f967a4252e9f40f349d3d8619e9981cf7595ea` ("desktop" below);
- kdeconnect-android `e74f8da3fe85b910288ba0214e17e38cfb3f6517` ("Android" below). The released
  app (1.37.6) is older and may differ; the interop tests decide. CI runs desktop 25.12:
  `announceNextSubJob` below is newer than that (26.12.0), and 25.12 hangs after it sends an empty
  file (see "Interop").

| Behaviour | Where |
|---|---|
| Packet fields, `text`, `url`, name cleaning, traversal check | desktop `plugins/share/shareplugin.cpp` |
| Packet types and direction | desktop `plugins/share/kdeconnect_share.json`, Android `plugins/share/SharePlugin.kt` |
| Sending several files, one after the other, on one port; 30 s wait | desktop `core/backends/lan/compositeuploadjob.cpp`, `uploadjob.cpp` |
| Short, long and unknown sizes; empty files | desktop `core/filetransferjob.cpp`, Android `CompositeReceiveFileJob.kt` |
| Batches on the phone; 1 s wait for the next file | Android `CompositeReceiveFileJob.kt` (`NEXT_PACKET_TIMEOUT_MILLIS`) |
| The phone waits 10 s for our connection | Android `backends/lan/LanLink.kt` (`sendPayload`) |
| Size `-1` when the phone does not know it | Android `helpers/FilesHelper.kt` (`uriToNetworkPacket`) |

**TwinDesk** @ `1004343`: `linux/filerecv.js`, `linux/filedrop.js`, `linux/sendto.js`,
`shared/received.js`, `shared/fastfile.js`, `shared/fx2.js`, `shared/drop.js` (`safeName`),
`docs/protocol.md` (fx2). For 07c: `linux/dragrecv.js`, `linux/fm.js`.

## Decisions

| Topic | Decision | Why |
|---|---|---|
| Wire | `kdeconnect.share.request` for phones and computers alike; no `deskweave.*` packet (`deskweave.files.*` came with 07d and 22) | one path to secure and test |
| Bytes | streamed, one 256 KiB buffer per transfer | Android's own buffer size; never a whole file in memory |
| Disk work | in tokio's blocking pool, one job at a time per transfer | a slow disk must not freeze the pointer, see "Disk work" |
| Order | per device, one file at a time in each direction | KDE Connect does the same |
| Partial file | hidden name in the receive folder, renamed when complete | the final name never holds fewer bytes than announced |
| Existing name | `name 2.txt`, never overwritten | TwinDesk `uniquePath` |
| Received files and links | **never opened**, also when the packet says `open` | differs from KDE Connect, see "Links and text" |
| Size limit | free disk space, minus a reserve | TwinDesk and KDE Connect have no practical limit |
| Dependencies | none | `tokio` has `spawn_blocking` in `rt`; `libc` is there already |

## Packets

### `kdeconnect.share.request`

| Field | Type | Sent by us | On receipt |
|---|---|---|---|
| `filename` | string | base name of the file | cleaned, see "File names". Missing with a payload: the time in ms, as KDE Connect does |
| `lastModified` | integer, ms | yes | set on the file if it is a whole number above 0 that `checked_add` and the system accept; otherwise ignored. A release build aborts on panic, so no peer value may reach plain arithmetic |
| `creationTime` | integer, ms | no | ignored (Linux cannot set it) |
| `numberOfFiles` | integer | yes | shown only; limited to 1 to 1 000 000 |
| `totalPayloadSize` | integer | yes | shown only; negative counts as unknown |
| `open` | boolean | no | **ignored** |
| `text` | string | no | see "Links and text" |
| `url` | string | yes (07b) | see "Links and text" |

- What counts, in this order: a payload or `filename`, then `text`, then `url`
  (`shareplugin.cpp`, `receivePacket`). A packet with none of them is dropped.
- A file adds the top-level `payloadSize` and `payloadTransferInfo.port`, as in
  `docs/protocol.md`.
- **An empty file has neither field.** `payloadSize` missing or 0 means empty, whatever the port
  field says. Both KDE Connect apps leave them out, and Android refuses a
  packet that has `payloadSize` without `payloadTransferInfo` (`NetworkPacket.kt`). The receiver
  creates the empty file and opens no connection.
- `payloadSize: -1` means "unknown size". We accept it and never send it.

### `kdeconnect.share.request.update`

`{"numberOfFiles", "totalPayloadSize"}`: new totals while a batch runs. We accept it from
both KDE Connect apps, for the display only. We never send it: each `deskweave send` is a batch of its own.

### Capability lists

`files-receive` adds both types to the incoming list. `files-send` adds
`kdeconnect.share.request` to the outgoing list. We send only to a paired, connected device whose
incoming list has `kdeconnect.share.request`.

## Payload transfers: what changes in `payload.rs`

03b hoped that this plan could reuse the module unchanged. It cannot: `offer` and `fetch` hold all
bytes in memory, limit the whole transfer to 30 s, and refuse size 0.

Reused as it is: the port range, the peer IP check, both TLS handshakes, the certificate check byte
for byte, `PayloadLimits`, `PayloadError`.

Changed:
1. In 07a, take the first half of `fetch` out as `dial(...) -> client TLS stream`: connect,
   handshake, certificate check. The caller gives the handshake limit. `fetch` calls it, and images
   behave as before.
2. In 07b, in the same way, `offer` becomes `accept_peer(...) -> server TLS stream`: listen, send
   the packet, accept one connection, handshake, certificate check. `offer` calls it.
3. Sizes become `u64` (`PayloadError`, `Packet::with_payload_info`). Images keep their limit.
4. `parse_payload_fields` stays strict for images. Files get their own small check, which returns
   `Empty`, `Known(size, port)` or `Unknown(port)`.
5. For files, `limits.timeout` (30 s) is a limit on **silence**: it starts again with every
   byte read or written, not with a full buffer. TwinDesk uses the same 30 s (`fastfile.js`, `IDLE_MS`). A wait for the disk does
   not count.
6. `MAX_OPEN_OFFERS` (4) stays for images only, so a long file never blocks a clipboard image.

`dial` and `accept_peer` are the only ways to a payload connection. No caller can skip a check.

## Disk work

The daemon has one thread, and no blocking pool "by design" (architecture, section 5). File
transfers are the first feature that breaks on this rule. A full write cache, a USB stick, a
network folder or a macOS permission prompt can block one `write` or `open` for seconds, and the
pointer would freeze with it. TwinDesk moved file work into its own process for the same reason
(`docs/protocol.md`, "Its own process").

**Decision: exception 3 to the thread rule**, for `docs/architecture.md`:

> 3. While the files feature uses the disk (a transfer, the clean-up at start, the folder check, the
>    menus), and for one second after, that work runs in tokio's blocking pool: at most one job at a
>    time per transfer, two when sending. Otherwise there is no thread.

- `open`, `read`, `write`, `close`, `rename`, `unlink`, `statvfs` and folder scans of this feature run through
  `spawn_blocking`. The network, TLS and all state stay on the daemon thread.
- A job gets the file and the buffer and gives both back. No shared state, no lock.
- **All disk calls of this feature are functions in `disk.rs`.** Each has a `debug_assert!` that it
  is not on the daemon thread, so every test checks this rule. No other file of the feature calls
  `std::fs`.
- **Also when a transfer is dropped:** the partial file keeps a runtime `Handle`, and dropping it
  hands the close and the delete to the pool. (Plain `spawn_blocking` panics outside a runtime, and a
  release build aborts.) Dropped on a pool thread, it deletes directly.
- Feature off waits for these jobs up to 2 s, exit up to 1 s, still inside `block_on`: a job queued
  after that never runs. Unpairing does not wait.
- The runtime is built with `thread_keep_alive(1 s)` (the default is 10 s).
- At exit, `shutdown_timeout(1 s)` replaces dropping the runtime, which would wait without a limit
  for a disk that does not answer.

**Measured at gate 0** (3 GiB, NVMe, ext4): the longest direct `write` took 42 ms with 64 KiB
blocks and 7 ms with 256 KiB, but one `unlink` took 45 to 78 ms. So a normal disk is not the reason.
Slow sticks, network folders and the macOS permission prompt are: there `open` waits until the user
answers.

**If the exception is refused:** the same code calls the disk directly, 64 KiB at a time. It is
simpler, and the pointer stalls whenever the disk does.

## 07a: receiving

### Path of one file

1. The registry passes the packet on only for a **paired** device, with the link's peer IP and
   certificate, as `ClipboardEvent::IncomingFile` does. The IP is that of the link the packet came on. Off or locked: dropped, `debug`.
2. It joins that device's queue. An entry holds only the clean name, size, port and time, never
   the packet. At most 1024 entries, because KDE Connect announces empty files without waiting;
   further ones are dropped with a `warn`. An `update` packet does not queue.
3. **An entry is dialled, TLS handshake included, as soon as it is the first waiting one**: at most
   one connection ahead per device. The phone gives up after 10 s without a handshake, and a slow
   disk may need longer for the file before it. Both KDE Connect apps connect at once too. While it
   waits for its turn it has no handshake or silence limit.
4. When its turn comes: check the free space, create the partial file, copy, finish.
5. The next file of that device starts. Devices do not wait for each other.

KDE Connect's desktop announces the next file while one is still going, on the same port, and lets
the connection wait (`announceNextSubJob`). One connection ahead fits that.

**Refusing.** KDE Connect has no "refused" packet; a sender just waits 10 s or 30 s. So for a file
we do not want (no space, too big) we close its connection, or open and close it if there is none
yet. The sender then fails at once. While the feature is off we open nothing.

### End of a file

| Announced size | Accepted when |
|---|---|
| N | at least N bytes came, then any end: close, error or silence. Fewer: failed |
| `-1` | the stream ended with a proper TLS close (`close_notify`). A cut connection or silence: failed |

- **More bytes than announced are kept**, up to the limits below. KDE Connect decided the same: the
  phone announces the size its media library reports, sends the file to its end, and the two can
  differ (`filetransferjob.cpp`, `transferFinished`). Cutting it would damage the file silently.
  TwinDesk refuses extra bytes (`filerecv.js`, `_chunk`); here the disk limits below do that job.
- **For `-1` a proper close is all we can check.** A cancel on the phone looks the same
  (`LanLink.kt`, `closeSafe`), so such a file may be cut short. `deskweave files` marks it
  `size unknown`, and the user documentation says so. KDE Connect cannot tell either.
- rustls reports a missing `close_notify` as `UnexpectedEof`. That is an error for `-1`, and the
  normal end once N bytes came.
- On failure, cancel or silence, the partial file is deleted.

### The security boundary

The attacker is a **paired device that is hostile or taken over**. It picks the name, size, port,
bytes and timing. Other programs of the same user are not an attacker: they can write to the folder
anyway. Other **users** who may write to it are one for whole folders (07d): what they put in the place of
our hidden folder is not followed, changed or deleted. The one step that goes by its path, the last `rename`, is checked
before and after.

**File names** (`clean_name`, a pure function):
1. Keep what follows the last `/` (`shareplugin.cpp`, `cleanFilename`).
2. Remove characters that hide or turn text: U+061C, U+200B to U+200F, U+2028 to U+202E, U+2060
   to U+206F, U+FEFF (`shared/drop.js`, `safeName`). `Report<U+202E>fdp.exe` must not look like a
   PDF.
3. Replace control characters (C0, DEL, C1) and `\ : * ? " < > |` with `_`, on every system. A USB
   stick (FAT, exFAT, NTFS) refuses them, and the file would be lost after it arrived
   (`linux/filerecv.js`, `safeName`).
4. Trim white space. Replace a leading `.` with `_`. A hidden file could be a new `.xprofile` if
   the user chose the home folder, and it could imitate our partial files.
5. Shorten to 240 bytes of UTF-8 at a character boundary. Keep an extension of up to 20 bytes.
   Then remove dots and spaces at the end.
6. Nothing left: `file`.

The result is one path component, never empty, `.` or `..`. It is joined to the folder and nothing
else; no path from the network is ever joined.

**Partial file:** `.deskweave-<16 random hex characters>.part` in the receive folder, opened with
`create_new` (`O_EXCL`). That refuses anything already there, links included. The random part comes
from `ring`, not from the peer.

**Final name:** try `name.txt`, `name 2.txt`, up to `name 999.txt`:
1. `create_new` on the final name. If it exists (also as a dangling link, or in another case on
   macOS), try the next one. The system decides, so there is no gap between check and use.
2. Rename the partial file over the empty file we just made. If that fails, remove the empty file.

Both steps run in one disk job, so a cancel cannot come between them. After `name 999.txt` the file
fails. An empty file is made by step 1 alone; it gets its time and quarantine mark too.

This needs only `std`, works on file systems without hard links, and never replaces a file. A crash
between the two steps can leave an empty file; that is accepted.

**Permissions:** the user's umask decides, as for a browser download. Never an execute bit.

**macOS quarantine:** set `com.apple.quarantine` on the partial file with `fsetxattr`, to
`0081;<Unix seconds, 8 lower-case hex digits>;Deskweave;`, so that Gatekeeper checks a received program before it runs. One `unsafe` call, allowed here. If it fails:
`debug`, and the file is kept.

**Size and space:**
- A size below `-1`, or above 16 TiB (TwinDesk's `FILE_MAX_BYTES`), is refused when
  the packet arrives.
- 100 MiB of the disk stay free. This is checked against the announced size at the file's turn, and
  again every 16 MiB, because the size can be a lie or unknown. `libc::statvfs`: one `unsafe` call,
  allowed here. The space comes from `f_bavail`, what this user may use.
- The same call must show 10 000 free inodes (`f_favail`), unless `f_files` is 0 (btrfs). It is made
  for empty files too: they use no space, so a peer could create them without end.
- A write error ends the transfer as failed.

**Ports and addresses:** only the link's own peer IP and ports 1739 to 1764. A packet can never
make us connect anywhere else.

**Slots:** a peer that sends one byte now and then holds only its own slot: its next files wait,
other devices do not. The user can cancel.

**Left-overs:** when the feature starts, delete regular files matching our exact partial name in
the receive folder that nobody has open, by their lock, or that were not written to for a day
(`sweepParts`). Links stay. Partial folders: `07d-folders.md`. Known limit: two computers that receive into one network
folder, on a file system that keeps locks to each computer. One that starts can delete a file that is
just arriving at the other.

**Logs:** device IDs, sizes and results. Never a name, a link, a text or a path.

### Links and text

KDE Connect's desktop opens a received `http`, `https` or `mailto` link at once, and opens a file
if the packet says `open`. **We open nothing by ourselves.** A hostile phone could otherwise start
the browser or another program on any page or file it likes, with no one at the computer.

- **`url`:** kept only if it starts with `http://` or `https://`, is at most 8 KiB and has no
  control or invisible characters.
- **`text`:** up to 256 KiB, the clipboard's own limit (`MAX_TEXT_BYTES`).
- Both go to the clipboard **if clipboard sync is running**, as KDE Connect does with text. They go
  as `ClipboardEvent::Incoming`, so the loop guard already covers them. Without clipboard sync, or
  in a build without it, the clipboard is not touched.
- `deskweave files` lists links; `deskweave files text` prints the last text. When printing to a
  terminal, control characters other than newline and tab become `?`: a text must not be able to
  send escape codes to the user's terminal.

### Receive folder

`files.folder` in the config; empty means Downloads.
- A chosen folder must be an absolute path to an existing folder. If it is gone (an unplugged
  drive), files go to Downloads meanwhile, and it is **not** created again
  (`received.js`, `receivedDir`).
- `deskweave files folder <path>` makes the path absolute before it sends it.
- Downloads on Linux: `XDG_DOWNLOAD_DIR` from `user-dirs.dirs` in the config folder. The value is
  absolute or starts with `$HOME/`; nothing else is expanded. Missing, or equal to the home folder:
  `~/Downloads`. On macOS: `~/Downloads`. Downloads is created if missing, when
  the first file arrives.

### Progress and cancel

- Every batch is a transfer with a number. Counters change as bytes move. There is **no timer** and
  no progress event: who wants to show progress asks.
- An incoming batch has no ID on the wire. A file joins the device's current transfer while that
  one still expects files, else it starts a new one.
- **A batch always ends.** A file that fails ends its transfer as `failed`; later files start a new
  one. A transfer with nothing queued or moving, whose last file ended over 10 s ago, is `failed`
  with `incomplete`, and says "2 of 3 files". (Until plan 21d it was `done`, and a sender that was stopped looked as if all had come. The
  number is the sender's, for its whole job, so after a restart of Weave in the middle of one the files from before are missing in the sum.)
  If the queue was full and we left files out, it is `failed` with `left_out`. This is worked out from the stored time when a packet arrives
  or `files` is asked, so it needs no timer. Entries
  queued behind a failed file go on in the new transfer, which expects only what is still missing.
- The daemon keeps one list, in memory only: the waiting and running transfers, and the last 20
  finished ones. A link or a text is an entry of its own. `files text` prints the newest text still
  in the list.
- **Cancel, receiving:** close the connection, delete the partial file, clear that device's queue.
  A KDE Connect sender stops its whole batch on that (`compositeuploadjob.cpp`, `errorOccurred`).
  If the sender had already written everything, its next file can still come, as a new transfer.
- **Cancel, sending (07b):** close without a TLS close. The receiver has fewer bytes than announced
  and deletes its file: both KDE Connect apps do, and so do we.
- **Losing the link** does not stop the file that is moving: its connection is checked on its own,
  and phones often replace their link. The rest of the batch fails if there is no link at its turn.
- **Unpairing** stops everything from and to that device at once.

For later: two jobs with the same totals, one right after the other, can become one entry if the first file of the second one comes
before the end of the first. An update packet before each new job would tell them apart.

## 07b: sending

`deskweave send <id> <file or link>...`

1. What starts with exactly `http://` or `https://` is a link. The CLI makes the paths absolute; the
   daemon opens the files. Both run as the same user.
2. Every path is checked first (exists, is a regular file, at most 10 000 files). One bad path fails
   the command, and nothing is sent. Folders: `07d-folders.md`. The type is checked **before** opening and
   again on the open file, because opening a named pipe would block. A link to a file is followed.
3. Links go out at once as `url` packets. Files become one batch. A device has one running batch;
   others wait, at most 16, because the menus cannot show "busy".
4. For each file: open, take its real size, send the packet, wait up to 30 s for the connection
   (`accept_peer`), copy, close with a proper TLS close, next file. The phone waits only 1 s for
   the next packet, so **the next file is opened, and its size read, before the current one gets its
   TLS close**. The phone then waits on the open connection, where its limit is 10 s.
5. Exactly the announced number of bytes is sent. A file that grew is sent up to that size. A file
   that shrank fails, without a TLS close, so the receiver deletes its part.
6. A failure ends the batch, as in KDE Connect.
7. `sent` means that all bytes and the TLS close were written. KDE Connect has no receipt. The help
   text says this. Since plan 22 another Weave tells when it has the file: then it is `arrived`.

### File manager menus (Linux)

While `files-send` runs, each paired device gets one entry, `Send to <name> (Deskweave)`, in the
file managers that are installed. They are rewritten when a device is paired, unpaired or renamed,
and removed when the feature is turned off. From `linux/sendto.js`:

| File manager | File |
|---|---|
| Nautilus | `$XDG_DATA_HOME/nautilus/scripts/Send to <name> (Deskweave)` |
| Caja | `$XDG_CONFIG_HOME/caja/scripts/Send to <name> (Deskweave)` |
| Nemo | `$XDG_DATA_HOME/nemo/actions/deskweave-send-<id>.nemo_action` |
| Dolphin (Plasma 6) | `$XDG_DATA_HOME/kio/servicemenus/deskweave-send.desktop` |

- **The device name comes from the network, and these files run commands.** The command holds only
  the program's path and the device ID, which can contain just letters, digits, `_` and `-`:
  `<path>/deskweave send --no-wait <id> -- <files>`. The path is the one of the `deskweave` next to
  the running daemon. It may hold spaces, quotes, `$` or `%`, so it is quoted for the shell in scripts
  and as a desktop entry in `Exec` (`sendto.js`, `sh` and `desk`; in `Exec`, `%` also becomes `%%`,
  which `desk` does not do). It is worked out once at start: after an upgrade Linux adds ` (deleted)`. The name is only a label or a file name, with
  control characters and `/` replaced and `%` and a leading `.` removed. It is never in a script
  body or an `Exec` line.
- The scripts use `"$@"`, not TwinDesk's newline-separated variable: a file name with a newline in
  it would turn into two paths, and the second could be any file.
- The scripts and the Dolphin file are executable. A file manager is installed if its program is on
  `PATH`, or in `/usr/bin:/bin` if that is empty.
- Devices with the same name: each shows its whole ID. A name is too short to hold one, so no device
  can take over the entry of another by a new name.
- Every file has the line `# Made by Deskweave`. Only files with that line are replaced or removed.
- Thunar is left out: its actions live in one file that belongs to the user. A Mac has no such
  menu yet.

## CLI and control commands

```
deskweave files                       switches, folder, transfers
deskweave files folder <path>|default
deskweave files cancel <number>
deskweave files text                  the last received text
deskweave send [--no-wait] <id> <file or link>...        (07b)
```

- Turning on and off is `deskweave allow` or `deny <device> files` (05c).
- `send` asks once a second and shows progress on a terminal. Exit code 0: all sent; 1: failed or
  cancelled. Ctrl-C stops only the display, and `send` says so when it starts. `--no-wait` returns
  once the batch is accepted. After `--`, everything is a file.
- Control command `files`, with optional `{"folder": string}` or `{"cancel": number}`, returns:

```json
{"receive": true, "send": false, "folder": "/path", "transfers": [
  {"id": 3, "kind": "file", "direction": "in", "device": "<id>", "at": 1766380000000,
   "state": "running", "name": "b.jpg", "files": 5, "filesDone": 1, "bytes": 1000, "bytesDone": 400,
   "received": [{"path": "/path/a.jpg", "bytes": 300, "sizeUnknown": false}], "error": null},
  {"id": 2, "kind": "link", "direction": "in", "device": "<id>", "at": 1766370000000,
   "state": "done", "url": "https://example.org/"}]}
```

  `state` is `waiting`, `running`, `done`, `failed` or `cancelled`. `bytes` is `null` if unknown.
  `kind` is `file`, `link` (with `url`) or `text` (with `bytes` only). `name` is the file
  that moves now, `at` the start in Unix ms, `received` the last 20 files of an incoming batch.
- Control command `files-text` returns `{"text"}`. `send` takes `{"id", "paths", "urls"}` and
  returns `{"transfer"}`, or `null` for links only.
- Errors: `NotFound` (device, number), `NotConnected`, `BadArgs` (paths, folder), `BadState` (off,
  not built, locked, not paired, or the device does not take files).
- `ipc::MAX_LINE` goes from 64 KiB to 1 MiB, so that a large selection fits in one request. The
  buffer grows only when a long line comes, and only the same user can connect. A selection that still
  does not fit gets a clear error from the CLI, before anything is sent.
- Config: `"files": {"receive": false, "send": false, "folder": ""}`.

## Feature switch

| Id | Cargo feature | Default | Needs | Incoming | Outgoing |
|---|---|---|---|---|---|
| `files-receive` | `files` | off | | `kdeconnect.share.request`, `.update` | |
| `files-send` | `files` | off | | | `kdeconnect.share.request` |

- **Two switches,** because an administrator may want to stop files leaving a computer, or coming
  in, without the other. TwinDesk has the same two (`acceptFromMac`, `dropToMac`).
- `files` owns no dependency and joins `full`. `payload.rs` is built with
  `any(feature = "clipboard", feature = "files")`.
- **Turning `files-receive` off** cancels incoming transfers, deletes partial files, clears the
  queues, removes the incoming entries, links and text included, and waits up to 2 s for a disk job. If the disk does not answer,
  the reply has a `"warning"`, and the job deletes its file when it ends.
- **Turning `files-send` off** cancels outgoing transfers, closes their listeners and removes the
  menu entries.
- **While on and idle:** no socket, no timer, no thread; one task waiting on a channel.
- **Plan 05 asked this plan to look at `clipboard-images` again:** it stays as it is. The payload
  code is now shared, so a Cargo feature for images would save almost nothing.
- **CI:** a fifth Cargo feature would double the powerset run. Use `--depth 2`: only pairs of
  features share code.

## Files

07a creates `src/files/mod.rs` (the controller: queues, transfers),
`src/files/name.rs` (cleaning, numbering), `src/files/disk.rs` (partial file, free space, folder,
sweep) and `tests/files.rs`. It changes `src/payload.rs`, `src/packet.rs`, `src/devices.rs`,
`src/daemon.rs`, `src/features.rs`, `src/identity.rs`, `src/lib.rs`, `src/bin/deskweave.rs`,
`crates/deskweave-core/src/ipc.rs`, `crates/deskweave/Cargo.toml` (the Cargo feature only),
`scripts/budget.sh`, `scripts/interop-kdeconnect.sh`, `scripts/interop-android.sh`, `ci.yml`.

07b creates `src/files/send.rs` and `src/files/menus.rs` (Linux only), and changes the same files.

The partial file is a small type that is deleted when dropped, unless it was finished, always
through `spawn_blocking` (see "Disk work"). A cancelled task, or a job that ends after its task is
gone, therefore cleans up by itself.

## Platforms

| | Linux | Intel macOS |
|---|---|---|
| Downloads | `user-dirs.dirs`, else `~/Downloads` | `~/Downloads` |
| Names | as above | the same; the file system ignores case, which `create_new` handles |
| Quarantine mark | none | `com.apple.quarantine` |
| Permission prompt | none | the system may ask once for access to Downloads; the disk job waits, the daemon does not |
| Menus | four file managers | none yet |

X11 and Wayland do not matter for this plan. They will for 07c.

## Port from TwinDesk

All in `shared/test/`. The PR body lists every case; this is the decision for each file.

| File | Decision |
|---|---|
| `received.js` | **ported** (07a): every case of the receive folder and of what may be saved |
| `received-names.js` | **ported** (07a): dangling link counts as taken, nothing is written through a link, no overwriting, numbering, case-insensitive disk, sweep. The sub-folder part of `batchPath`: n/a, no folders (07c) |
| `drop-async.js` | **ported** (07a): 40 MB in order while the disk is behind; cancel half-way leaves nothing. Wrong checksum: n/a, there is none; the short-file test takes its place |
| `drop.js` | **ported** (07a): the reversed file name, bytes that do not match the size, too big is refused, off takes nothing, a program is never run. The rest: n/a, the Drop chat room is not planned |
| `fastfile.js` | **ported**: both ways, empty file, 300 small files, backpressure, wrong certificate, unreachable sender, cancel half-way. Token, Bluetooth and HTTP fallback cases: n/a, one transport |
| `fastfile-regressions.js` | **ported**: reset, cancel (also after the last byte), broken stream, aborted peer, normal end. Cases about reused IDs, late HTTP callbacks and tokens: n/a, a transfer is one task that owns its connection |
| `fx2.js` | **ported**: empty file, many small files, cancel then the next file, nothing runs until needed, a stalled transfer is dropped. Ranges, hashes, fxPlain, engine process: n/a, not built |
| `filedrop-done-view.js` | **ported** (07b): a finished transfer never shows a file still going |
| `file-shelf.js` | the received list is bounded: **ported** (07a). The shelf window: n/a, no such window |
| `asked-send.js` | receiving off refuses, a dropped or unpaired link stops the batch: **ported** (07a). "Asked for" files: n/a, we never ask the phone for files |
| `outbox.js` | a file that is gone is reported: **ported** (07b), as an error. The rest: n/a, no outbox |
| `fx2-quit.js`, `fx2-welcome.js`, `files-fallback.js` | n/a: they test a second process, its port and falling back from it |
| `files-mesh.js`, `filedrop-mesh.js` | "one per device": two devices send at once and do not wait for each other: **ported** (07a). Their peer routing: n/a, a link is direct |
| `files-relay.js` | n/a: no relay |
| `zipstream.js` | n/a: only TwinDesk's QR-code page uses it |

## Tests

**Unit, 07a**
1. `clean_name`, as a table: `../../etc/passwd`, `/etc/passwd`, `a/b/`, `..`, `.`, empty, `.bashrc`,
   `.deskweave-0123456789abcdef.part`, a newline, an escape code, U+202E, 300 bytes of
   two-byte letters with an extension, `a\b`, `Photo 12:30.jpg`, `a*?"<>|`, `name. .`. Every result is one normal path component of at most
   240 bytes.
2. Numbering and placing; an existing link, dangling or not, is left alone; `a.tar.gz`.
3. Parsing `user-dirs.dirs`: `$HOME/x`, absolute, `$HOME/`, another variable, missing file.
4. Free space and free inodes: fake values below, at and above the limits; `f_files` of 0.
5. Sizes: missing, 0, -1, -2, `i64::MAX`, 16 TiB, 16 TiB + 1; `parse_payload_fields` is unchanged.
6. The queue: order, the 1025th entry, cancel, `numberOfFiles` of 0, -5, and `i64::MAX`.
7. `lastModified`: 1, `i64::MAX`, a string, a fraction.

**Integration, 07a** (`tests/files.rs`, raw paired peer on loopback)
1. One file: same bytes, `lastModified` set, mode without execute bits, no `.part` left.
2. Three files with one empty, the second announced while the first still runs, on one port.
3. 300 small files.
4. Short stream; long stream (kept); size `-1` with a proper close (kept) and without (deleted).
5. Cancel half-way; unpair half-way; feature off half-way: no file and no partial file is left.
6. Link lost half-way: the file still completes.
7. Memory (Linux): the peer stops half-way through 64 MiB. `RssAnon` is at most 2 MiB above idle,
   with at most 3 threads. After the end, 1 thread again within 3 s.
8. A text and a link: listed; on the clipboard only when sync runs; nothing is started.
9. Receiving off, and locked by policy: no connection is made, and locked is not advertised.
10. Two files of an announced five, 10 s, then a batch of one: the first is `failed`, the second
    `done`. (The 10 s are shorter in test mode.)
11. N bytes, then silence with the connection open: the file is kept.
12. **Slow disk** (an environment variable, test mode only, that sleeps 3 s in every function of `disk.rs`;
    this plan allows the longer test):
    `deskweave status` answers within 200 ms during receive, cancel and feature off, and feature off
    returns after 2 s with a `warning`.
13. With the same slow disk and a sender that waits less than one write takes: two files both arrive.
14. The daemon is stopped half-way through a file: it exits cleanly, and no part is left.
15. macOS: the quarantine value can be read back from the final file.

**Attack tests, 07a**
1. Unpaired device: the packet is dropped, and no connection is made.
2. Payload server with another valid certificate, and with the right certificate but the wrong key:
   nothing is written.
3. Every name from unit test 1, sent for real: nothing appears outside the receive folder.
4. The receive folder holds a link, `a.txt`, to a file outside. A received `a.txt` becomes
   `a 2.txt`, and the link and its target stay unchanged.
5. A declared size larger than the disk: refused, and the sender sees it within 5 s.
6. A size of 10 bytes, then endless data, with a small fake free space: stops at the reserve, and
   the partial file is gone. (The fake is an environment variable, in test mode only.)
7. A peer that connects and stays silent: closed after the limit, and another device's file
   arrives meanwhile.
8. `"open": true` with a `.desktop`, `.command` or `.sh` file: saved, not run. Recording fakes of
   `xdg-open` and `open` are first on `PATH`, here and in integration test 8, and stay unused.
9. Links `file:///etc/passwd`, `javascript:...`, and one with an escape code: not kept.
10. The log, at `trace`, holds none of the names, links or texts used above.
11. Empty files without end, with a small fake number of free inodes: refused at the limit.

**07b**
1. One file, an empty one and a third as one batch: the raw peer sees one packet at a time, the
   right fields, no payload fields for the empty one, and the right totals.
2. A folder, a missing path, a named pipe: refused at once, and nothing is sent.
3. Wrong and stolen certificate on fetch: no byte is sent, as in `tests/payload.rs`.
4. A file that shrinks while it is sent: the peer sees fewer bytes and no TLS close.
5. The receiver closes half-way: the batch fails, and the next `send` works.
6. Four long sends do not block a clipboard image.
7. **Menu injection:** a device named `x' $(touch pwned) %F` with a newline and an `Exec=` line in
   it: the entries hold the ID only, and running the script creates no `pwned`. A selected file
   whose name contains a newline is passed on as one file.
8. Turning the feature off removes our entries and leaves a user's own script alone.
9. Two real daemons send to each other at the same time.
10. Three files on a disk that needs 1.5 s for an `open`: the raw peer, which waits 1 s for the next
    packet like the phone, gets all three.
11. A program path with a space, a quote and `%`: every menu entry runs it.

**Interop**
- Desktop (`scripts/interop-kdeconnect.sh`): `kdeconnect-cli --share` with two files and an empty
  one arrives here, the empty one **last**: 25.12 hangs after it, a known limit of that version (07a); `deskweave send` of the same arrives there (07b).
- Android (`scripts/interop-android.sh`): share a file to us with `am start -a
  android.intent.action.SEND` and `ShareActivity`, which is exported, with
  `--es deviceId <id>`, else the app asks which device (07a); `deskweave send` with
  three files, then compare them with `adb shell` (07b). The payload port must be forwarded with
  `adb forward` for one direction and `adb reverse` for the other. Do them one after the other:
  while `adb forward` holds a port, the daemon takes the next one. If the app cannot be driven this
  way, say so under Questions.

## Budgets

- The rows for `files-receive`, `--depth 2` and `thread_keep_alive` come with 07a (2), the row for
  `files-send` with 07b (1).
- No budget changes. New rows in `scripts/budget.sh`: own memory and threads with both switches on
  and no transfer, against the existing limits (1 MiB, 1 thread).
- `deskweaved` should grow by less than 100 KiB in each PR. Report the number, and explain more.
- The minimal build does not grow by more than what the control commands need (9 KiB in 07a).
- For information, in the PR body: time and CPU for 1 GiB between two daemons on loopback.

## Documents to change

- `docs/architecture.md`: thread exception 3; one line on where received files go; section 5 still
  calls payload transfer a core part, but it is built on demand.
- `docs/protocol.md`: the two share packets, the end-of-file rules, the capability lists.
- `docs/plan/00-roadmap.md`: 07 split into 07a, 07b and 07c.
- User documentation: turning it on, the folder, that nothing is opened and nothing pops up yet (run
  `deskweave files`), what `sent` and `size unknown` mean.

## Hands-on checkpoint

A real phone, on a real network, both ways: photos (also ones whose size the phone does not know),
a video over 4 GB, a link, a text, cancel from each side, a full USB stick, and mouse sharing while
a large file runs. On macOS: the permission prompt, and Gatekeeper on a received program.

## Done when

**07a**
- [ ] A file, several files, an empty file, a link and a text arrive from KDE Connect on the desktop
      and on Android.
- [ ] Every attack test passes, and fails when its check is taken out.
- [ ] The final name never holds fewer bytes than announced, and nothing is overwritten.
- [ ] The slow-disk test passes: the daemon answers while the disk does not.
- [ ] A transfer needs at most 2 MiB more memory, whatever the file size.
- [ ] The daemon has one thread again after a transfer, and none was added while idle.
- [ ] Clipboard images still pass all their tests.

**07b**
- [ ] `deskweave send` works to KDE Connect on the desktop, to Android and to Deskweave, with
      progress and cancel.
- [ ] The menus appear and go with the switch, and a hostile device name can do nothing.

**Both**
- [ ] `files-receive` and `files-send` follow plan 05: build, switch, policy.
- [ ] The documents above are updated, and budgets pass on Linux and Intel macOS.
- [ ] The PR body has the TwinDesk test mapping.
