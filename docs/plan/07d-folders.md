# 07d: Sending a whole folder

Revision 3, after two reviews. **Built,** before 07c, which sends dragged folders with it. It needs 07a, 07b and the
window (06).

## Goal

Choose a folder, and it is on the other computer, complete or not at all. From the window, from the menu of the
file manager, or with `deskweave send <device> <folder>`. Only between computers with Deskweave: KDE Connect
has nothing for folders, so phones and KDE computers go on refusing them.

**Our own code** (issues #59 and #60). They override the port rules in `AGENTS.md`: nothing here is ported. TwinDesk only
shows what the feature does and which cases to test. No new dependency.

**`unsafe`** is allowed by this plan in one new file, `files/dir.rs`, each block with `// SAFETY:`. Also `unsafe impl Send for Dir`:
an open listing moves between the threads of the pool, one trip after the other. The rest needs none.

## What people see

| Case | Result |
|---|---|
| Sending | one entry in the window, like a file: the name of the folder, the bytes, Cancel |
| Arrived | the folder in the receive folder, with "Show in folder". Until then nothing to see there |
| `Photos` is there already, as a file or a folder | `Photos 2`. Nothing is merged or replaced |
| Lost link, cancel, full disk, feature turned off | the transfer fails with its reason, and nothing of the folder is left |
| Links, pipes and devices in it, and what went away meanwhile | not sent. "3 items were not sent" at the end |
| A file or folder in it that may not be read | the transfer ends and names it. Else somebody would miss it only much later |
| The other side cannot take folders | refused before anything is sent (`is_folder`) |
| Files and folders together | one transfer. Each folder counts as one item |

## Rules

- **One connection for the whole folder.** One for each file would cost signatures and round trips every time, too much
  for a project folder with 20 000 small files.
- **Counted first.** All folders of a batch are counted after `send` has answered and before its first packet:
  `totalPayloadSize` needs the sum, and a pause of 10 s between two items ends the batch on the other side. The numbers
  are only a claim, the folder may change until its turn comes.
- **Names** go through `clean_name` on the receiving side, as for files. So `:`, `?`, `*`, `"`, `<`, `>`, `|` and `\` become `_`,
  dots and spaces at the end go away, and a name over 240 bytes is cut, also between two Linux computers. One thing
  differs: inside the folder a dot at the start stays, or a `.git` would be broken. The folder's own name cannot start
  with one. A name that is not UTF-8 is sent with replacement characters, as today.
- **Equal names** after that, or on a disk that does not tell `a` from `A`: the later one gets a number. For a folder it goes
  to the end (`v1.2 2`): what follows its dot is no extension.
- **The folder's name** is the last part of the path. If there is none (`..`), it is that of the real path. `/` is refused.
- **Links** are never followed inside the folder. If the chosen folder itself is a link, it is followed once, as for
  files today, and keeps the name of the link.
- Kept: names, content, the time of files. Not kept: rights (no execute bit, as in 07), the time of folders, links.
  So a program of a Mac (`.app`) does not start on the other side. The documentation says: zip it.
- No switch of its own. It belongs to `files-send` and `files-receive`, with their Cargo feature, word and lock.

## On the wire

A new packet `deskweave.files.folder`: outgoing for `files-send`, incoming for `files-receive`. A device that does not
list it gets no folder. An older Deskweave does not list it.

| Field | Meaning |
|---|---|
| `name` | of the folder |
| `entries`, `bytes` | files and folders in it, and the bytes of the files. For the bar and the first check of the space |
| `numberOfFiles`, `totalPayloadSize` | of the whole batch, as in the share packet. The folder counts as one file |
| `payloadSize`, `payloadTransferInfo` | always `-1`, and the port. The receiver does not look at the size: only the records say what is complete |

The payload is a row of records. Numbers are little-endian. A name is a `u16` length, at most 1024, and UTF-8.

| First byte | Then | Meaning |
|---|---|---|
| `F` | name, `u64` size, `i64` time in ms (0: unknown), the bytes | a file here |
| `D` | name | a folder here, and go into it |
| `U` | | go up |
| `E` | | the end, only at the top |

**Complete** is only a stream with `E`, nothing after it, and then a proper TLS close. An error or silence after `E` fails.
There are no paths. The transfer also fails at an empty or longer name, `.`, `..`, a name with `/` or a zero byte, an
unknown record, `U` at the top and `E` further down. There is no version field: a new kind of record needs a new packet.

## Part 1: the daemon and the command (about 600 lines without tests)

**`files/folder.rs`** (new): the format, pure, no disk and no network. `Reader` takes pieces of any length and gives "file",
"bytes", "folder", "up", "end" or an error. The writing side is a function for each record.

**`files/dir.rs`** (new, Linux and Mac, with `libc`): an open folder and its listing. A check by path and `read_dir` would follow a
link that takes the place of a subfolder in between, and send files from outside.
- `Dir::open(path)` for the chosen folder: `O_DIRECTORY`, follows a link. `child(name)`: `openat` with `O_DIRECTORY | O_NOFOLLOW`.
  `file(name)`: `openat` with `O_NOFOLLOW | O_NONBLOCK`. All with `O_CLOEXEC`.
- `next()`: `fdopendir` and `readdir`, without `.` and `..`. `errno` is set to 0 before each `readdir`, so an error in the middle
  of a listing is an error and not the end; only `ENOENT` is the end, a Mac may say so in a deleted folder. `kind(name)`:
  `fstatat` with `AT_SYMLINK_NOFOLLOW`. Drop: `closedir`.
- For the receiver: `make_folder` (`mkdirat`), `make_file` (`O_CREAT | O_EXCL | O_NOFOLLOW`), `remove` and `clear`, all in an open folder.

**`files/disk.rs`**, all in the pool with the guard, like the rest. **One trip to the pool handles at most 256 entries** and
ends after half a second (the other side gives up after 30 s without a byte, and "off" waits 2 s), for the count, the walk and the tree. So a cancel and "off" never wait long for a slow disk. (Deleting what is left of a broken
transfer is one job: nobody waits for it.)
- `Walk` sends. A trip fills one buffer of 256 KiB with records and ends when it is full, too. It keeps one `Dir` for each
  level. For each entry: `kind`, then open, then ask the open file whether it is a regular one, and **only then** write the
  record. `ENOENT`, `ELOOP` or `ENOTDIR` at the opening: it changed meanwhile, so it is left out and counted, like links,
  pipes, devices and our own `.deskweave-*.part`. Every other error ends the transfer (`cannot_read`), also in a listing.
  Exactly the announced bytes are sent: a longer file is cut, a shorter one ends the transfer.
- The count is the same `Walk` without opening files and without a buffer, in trips, too.
- `Tree` receives. It makes `.deskweave-<16 hex>.part/` in the receive folder with the mode 0700, opens it without following a
  link, checks that it is empty and ours, keeps a lock on it, and puts an empty file `.deskweave-partial` into it, the marker.
  It keeps the folders of the current level open, and reaches everything through them and never by its path.
  Every file and folder in it is made with "must be new"; at "exists" the next number is tried, up to 999, and each try
  counts as an entry. A trip ends after 256 of them, and the rest of the buffer waits for the next one. Each file gets the
  mark of a received file (quarantine on a Mac), and each folder, too: some programs of a Mac are folders.
- **The end:** `create_dir` claims the final name, or the next free one; a plain `rename` would replace an empty folder of the
  user. If the hidden path is still the open folder (device and inode), `rename` puts it over the claimed one, and the
  same look follows there. Only then it
  gets the mode of an ordinary new folder, which one inside it has shown before (a disk without rights: ignored). If `rename` fails, `remove_dir` takes the claimed one away. At `ENOTEMPTY` or `EEXIST` the next number is
  tried; every other error ends the transfer.
- Drop empties the open folder in the pool, and removes the hidden path only if it is still that folder. The end of the program waits only 1 s for the disk, so a
  stop can leave a rest, like a crash. `sweep` now also takes folders with our name that are a day old **and** whose lock
  is free (the time of the top folder does not move while files arrive deep in it), **and** that are ours, with the mode 0700
  and the marker in them. So a rest goes at the first start after a day. It stays if the disk cannot lock or has no rights
  (a FAT stick), and after a crash in the moment between the marker and the `rename`.

**`files/send.rs`**
- `check_files` lets a folder pass if the device lists the packet, and does not look into it. Else: `'x' is a folder, and <device>
  cannot take folders`, with `is_folder`. A folder is then an item between the files, in their order.
- `target()` asks only for the share packet today. It gets the packet type, and asks again when the turn of the folder comes.

**`files/mod.rs`**
- The packet becomes an `Entry` with a mark "folder" in the same queue, with the same one connection ahead. `Received` gets the
  path of the folder and the bytes of its files; `size_unknown` is false.
- **A blocked write of a folder may wait 5 minutes**; for files it is the 30 s of today. The trips cannot help here: a blocked write goes on only after a lot has drained (measured on
  loopback: about 500 KiB, with 7.5 MiB on the way). A stick that takes 17 small files a second needs longer than
  30 s for that.
- **After the end of a folder the sender waits until the other side closes with a TLS `close_notify`.** It does
  that once the folder has its name. So the next item, or the next command, never waits for that disk, and "sent" means for a
  folder that it is there. Any other end is a failure. Until then the window shows the folder as running, and Cancel works.
  `TCP_USER_TIMEOUT` (60 s, `link.rs`) is taken away from these connections: Linux ends a connection with it whose
  window stays closed, also when the other side answers (tried). So a computer that dies is noticed after 5 minutes.
- **Still busy.** What is on the way at the end can need longer than 5 minutes: 7.5 MiB of files of 1 KiB are 7 minutes at 17
  a second. So the receiver sends one byte after a trip, at most every 10 s, and each one gives it 5 minutes more. Every trip
  is progress: it takes something out of the buffer, or tries names. The sender reads only after its own end; until then
  the few bytes lie in the buffers. A hostile device can hold up the queue to itself that way, for 10 000 reads at most.
  Nothing else waits for it, and Cancel works.
- **A stop during that wait** (Cancel, the feature off, unpairing, the end of the program): the end of the folder is sent
  already. So these connections close with a reset (`SO_LINGER` 0), and the receiver asks for an error of the socket
  after each trip and before the final name. In the very last moment a stop can come too late: then the
  sender shows "cancelled", and the folder is there.
- **The receiver reads on after each trip**, not only when the whole buffer is on the disk.
- **Progress** counts only the content of files, on both sides, not the records: a folder of empty files is "0 of 0". So `Walk` and
  `Tree` say how many bytes of a buffer are content. While counting, `name` is the folder and `bytes` is null.
- New in the status: `skipped`, how many items were left out. Only the walk that sends fills it, not the count.

**Smaller ones**
- `packet.rs`, `payload.rs`: the size becomes an `Option<u64>` in `with_payload_info` and `accept_peer`, as it has no sign today. `None`
  gives `Some(-1)`. A number that is too big for `i64` stays without a size, as today. Images and files go on giving a number.
- `name.rs`: `clean_name` can keep a dot at the start; `numbered` for folders. `features.rs`: the packet in both lists, and the text of
  the word `files` (line 182): "send it files, folders and links, and receive them". `devices.rs:891`: it goes where the share
  packets go.
- `bin/deskweave.rs`: "sent Photos, 3 items were not sent". With other things in the batch: "sent 5 items, ...".
- **The window, as far as part 1 needs it:** the two `is_file` in `chooser.rs` (lines 41 and 140) become `exists`, or a received folder is
  "not there". The new word `folder_too_big` in `words.rs`, in the test list of `answers.rs` and in `06-window.md`: "This folder is too
  big. More than 1 000 000 items, more than 32 folders in each other, or a path that is too long."
- **Tests that change:** `real.rs:315` (`two_computers` expects a refusal; now a small folder arrives), `link.rs:754`, `features.rs:701` and
  `:852`, `tests/allow.rs:101` (the lists), `tests/files.rs:206` and `:1259` (the texts).
- Documents: `00-roadmap.md`, `features.md:156`, `07-files.md` (18, 264, 329), wiki, and `protocol.md`. There also, as accepted: **a `.git` arrives with its
  configuration, and git runs commands that stand in it.** It is like an unpacked archive: open only what you trust.

## Part 2: the window and the menus (about 200 lines)

Built as follows.

- **"Send a folder"** stands beside "Send files", equally wide. The dialog for it has this title; the one for the
  receive folder has its own. On a Mac the title is a line in the dialog, which has no title bar.
- **A device that takes no folders** has no such button, and its line at the switch says "Send and receive, no folders". For
  that `devices` has `takesFolders` for each connected device. So the window says it before somebody chooses one. If it
  happens all the same (dropped, or taken back meanwhile): "This device cannot take folders. Choose the files in it."
- **While it is sent:** "Counting files", then how many are not there yet and the time left ("3 files, 2 min left"), then "Being saved there" until the other
  side has it. For that a transfer that is sent has `folders`, the bytes of each folder as soon as they are counted, and
  `saving`. The size of a folder is shown when it is known.
- **At the end:** "Sent to the MacBook. 3 items in it were not sent, such as links." That line stays longer than a plain one.
  If something in a folder cannot be read, the window names it. A broken folder is offered again as a whole.
- **Only empty files:** the bar goes by the number of files, there are no bytes to go by.
- **"Show in folder"** works for a folder as for a file. If it was deleted meanwhile: "It is not there any more."
- **Dropping.** Files and folders can be dropped on a device on the map, or on its side: "Or drop them here." below the buttons
  says so. While they hang over the window, the device that would get them has a ring and the words "Let go to send".
  Beside all devices they go to the open one, or to the only one that can get files. Otherwise the window says what to do.
  A drop that cannot be sent is never silent.
  Where the pointer is: Wayland says it, X11 and macOS are asked every 20 ms, only while something hangs over the window.
  Who gets them is fixed when they are let go, and nothing changes it later: on Wayland before the names are read, which may take the
  other program 5 s, on X11 at the first look without a held button. After 1 s without a button and without files the drag is
  over: the other program has died. A page that turns, or a device that goes away, leaves nobody under the pointer until it is looked
  up again. Nothing on the map moves during a drag, so on the row below the map only the ring shows it.
  What is not on this computer, such as a picture of a web page, is not sent, and the window says how many. On X11 winit refuses
  the whole drag if one of them is of that kind; then nothing hangs over the window.
  winit tells nothing of drags on Wayland. So `drag.rs` listens to `wl_data_device` itself, on the connection of the window, in a thread
  that sleeps otherwise. For that `wayland-client` and `x11rb` are direct dependencies of the window; winit
  brings both along in the same versions, so nothing new is built.
  GNOME tells only one `wl_data_device` of each program: the first in a list that it turns round with each new focus. The clipboard
  of the window has one in it, too. So two more of ours are made, each when the focus goes away, and then one of ours is at both ends.
  They are never released: a drag that is on its way to a released one would end the connection, and with it the window. Other
  desktops tell all of them the same; the first one counts. The yes to a drag is repeated with each step: a late word of the other
  program about its own window can take it back.
  On X11 any program can pretend a drag. It could just as well press "Send files" itself, so nothing guards against it.
- **Menus:** Nemo gets `Extensions=any;` in place of `nodirs`, Dolphin `inode/directory` in addition. Nautilus and Caja pass
  folders already. The menus of an older version are replaced at the start, as today.

`left_out` stays as it is, it is about a full queue.

## Limits against a hostile peer

- 32 folders in each other below the chosen one, 1 000 000 entries, 16 TiB in total, 30 s of silence from the sender. The sender finds the
  first three while counting, so the user hears it before anything is sent (`folder_too_big`). The receiver counts for
  itself and believes nothing.
- Free space and free inodes are checked with the announced numbers, then every 16 MiB and every 1000 entries.
- **Long paths:** a system takes `PATH_MAX` with its zero byte, 4096 on Linux and 1024 on a Mac. The receiver measures each path
  with the longer of the hidden name and the final name with its number, so nothing is out of reach after the `rename`.
  Links in the path of the receive folder count with what they lead to, as a Mac does it.
  Too long: the transfer ends there with `folder_too_big`, and the sender hears that it was broken off.
- Nothing is written through a link: the hidden folder is new and only for this user, no record makes a link, and "must
  be new" refuses one. Other programs of the same user are not an attacker (07).
- **Other users are, if they may write to the receive folder** (a folder of a group). They can rename the hidden folder and put a
  link or a folder of the user in its place. So nothing goes by its path except the last `rename`,
  which is checked before and after, and nothing is deleted or gets another mode because of its name alone. If somebody swaps the
  two just between the look and the `rename`, their folder gets the final name and stays, and the transfer fails. They can still delete, move or replace what is complete, like every file there.
- One folder at a time for each device, in the queue of the files. Nothing starts by itself. Logs have no names.

## Budgets

- At rest nothing new: no thread, timer or wake-up.
- At most 2 MiB more memory for a folder of any size on a local disk: 33 open listings of about 32 KiB, and the buffer. A
  network disk, or a stick with big clusters, may ask for bigger listings. The count gives its memory back at once. At most 35 open files: a Mac allows 256.
- At most 45 KiB more in `deskweaved`. In the window 91 KiB, of which 39 KiB are for dropping; it was planned with 10 KiB, without that.
- For information: 20 000 files of 1 KiB between two daemons on loopback. Aim: under 10 s on an SSD.

## Tests

| What | How |
|---|---|
| Format | there and back in pieces of 1 byte and of 256 KiB; cut at every byte; each forbidden name and record, a name of 1024 and 1025 bytes; `E` without a TLS close, silence after `E`, a byte after `E`; random bytes never panic |
| Walk | hidden and empty files, empty folders, umlauts, a name that is not UTF-8, a link to `/etc`, a link to the folder above, a pipe (does not hang), a `.part` of ours, the chosen folder as a link, `..` and `/`. A file and a **subfolder** without rights: both end it. A file that shrinks, grows or goes away. A subfolder swapped for a link between `kind` and `child`: nothing from outside is sent. An error in the middle of a listing is not its end |
| Receiving | `a` and `A` where the disk does not tell them apart, `a:b` and `a_b`, `v1.2` twice, a name over 240 bytes, 32 levels and 33, a path that fits only with one of the two names, more entries and bytes than announced |
| **Slow disk** (the one of 07) | One trip makes at most 256: 13 000 empty files, 25 000 pairs of `D` and `U`, 999 equal names, and one more fails. Turning off waits for one trip only, also while counting. Well over 8 MiB of small files (less fits into the buffers of the connection) with a short `DESKWEAVE_PAYLOAD_TIMEOUT_MS`: the sender waits (`DESKWEAVE_FILES_FOLDER_WAIT_MS` in tests), and ends when that is over, too. Three items, and two commands in a row, with slow disks on both sides. A disk that needs longer than the sender waits; bytes and then no proper end; more bytes than allowed |
| The final name | taken by a file, a full folder, an **empty** folder, a dangling link; filled between claim and `rename`; `rename` fails for another reason: the claimed folder is gone. The mode is that of an ordinary new folder |
| Another user | played by renames: a link, or a private folder of the user, in the place of the hidden one; an empty folder there, too. `sweep` leaves folders without the marker or with another mode. Not tested: that `sweep` leaves the folder of another user, as that needs a second user |
| Two daemons | files and folders in one batch, a count of more than 10 s before the first packet; the bar with empty files; cancel on each side, unpairing, feature off, full disk, no inodes: nothing is left. Cancel and feature off at the sender while it waits for "saved", too. After a cancel the memory comes back. What a killed program leaves: `sweep` removes it once the test has set its time back by a day, and leaves a younger one and a locked one alone |
| Other devices | KDE Connect and a phone: refused, nothing was sent, files still go. The peer stops listing the packet while the folder waits. `-1`, a size and a size over `i64` in the packet |
| Dropping | tried in containers with real programs: GNOME 46 and Sway on Wayland, and X11. A file, a folder, only text, Escape, leaving again; onto a device, beside all; before and after the window had the focus and the clipboard, and with many changes of the focus. In the tests: who gets it, each answer, and a whole drag on X11 with a program of the test, also one that dies during it |
| Window | the button, the texts, "Show in folder" for a folder, the rest after a broken folder. Menus: a folder, and both together |
| Mac on GitHub | names, quarantine on a file deep inside and on the folders, the lock on a folder, `dir.rs` |

**By hand, from the window, part 2:** a photo folder and a project folder, in both ways; cancel in the middle; the same
folder twice; a folder from the menu of the file manager.

## Left out, and why

- **Merging into a folder that is there, or going on after a break.** Both need rules for files that differ. That
  would be synchronising, not sending. (Going on after a break came with [22d](22-files-arrive.md), between two computers with Weave.)
- **Compressing.** Photos and videos gain nothing, and it costs a dependency and processor time.
- **Links as links.** They may point out of the folder; a link from somebody else is a way out of the receive folder.
- **The execute bit.** Scripts in a project folder lose it, as every received file does.
- **A folder for a phone,** as a zip file: later, if somebody asks.
