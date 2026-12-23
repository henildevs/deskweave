# 07d: Sending a whole folder

Revision 1. Built before 07c, which later sends dragged folders with it. It needs 07a, 07b and the window (06).

## Goal

Choose a folder, and it is on the other computer, complete or not at all. From the window, from the menu of the
file manager, or with `deskweave send <device> <folder>`. Only between computers with Deskweave: KDE Connect
has nothing for folders, so phones and KDE computers go on refusing them.

**Our own code** (issues #59 and #60). They override the port rules in `AGENTS.md`: nothing here is ported. TwinDesk only
shows what the feature does and which cases to test. No new dependency.

## What people see

| Case | Result |
|---|---|
| Sending | one entry in the window, like a file: the name of the folder, the bytes, Cancel |
| Arrived | the folder in the receive folder, with "Show in folder". Until then nothing to see there |
| `Photos` is there already, as a file or a folder | `Photos 2`. Nothing is merged or replaced |
| Lost link, cancel, full disk, feature turned off | the transfer fails with its reason, and nothing of the folder is left |
| Links, pipes and devices in it | not sent. "3 links or special files were not sent" at the end |
| A file in it that may not be read | the transfer ends and names the file. Else somebody would miss it only much later |
| The other side cannot take folders | refused before anything is sent (`is_folder`) |
| Files and folders together | one transfer. Each folder counts as one item |

## Rules

- **One connection for the whole folder.** One for each file would cost signatures and round trips every time, too much
  for a project folder with 20 000 small files.
- **Counted first,** for the bar and the free space, after `send` has answered. The numbers are only a claim: the
  folder may change until its turn comes.
- **Names** go through `clean_name` on the receiving side, as for files. So `:`, `?`, `*`, `"`, `<`, `>`, `|` and
  `\` become `_`, and dots and spaces at the end go away, also between two Linux computers. One thing differs: inside
  the folder a dot at the start stays, or a `.git` would be broken. The folder's own name cannot start with one.
- **Equal names** after that, or on a disk that does not tell `a` from `A`: the later one gets a number.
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
| `entries`, `bytes` | files and folders in it, and their bytes. For the bar and the first check of the space |
| `numberOfFiles`, `totalPayloadSize` | of the whole batch, as in the share packet. The folder counts as one file |
| `payloadSize`, `payloadTransferInfo` | always `-1` (another value: ignored), and the port |

The payload is a row of records. Numbers are little-endian. A name is a `u16` length and UTF-8.

| First byte | Then | Meaning |
|---|---|---|
| `F` | name, `u64` size, `i64` time in ms (0: unknown), the bytes | a file here |
| `D` | name | a folder here, and go into it |
| `U` | | go up |
| `E` | | the end, only at the top. Then the TLS close |

There are no paths. An empty name, `.`, `..`, or a name with `/` or a zero byte ends the transfer. So do an unknown
record, `U` at the top, `E` further down, anything after `E`, and a stream that ends without `E`.

## Part 1: the daemon and the command (about 480 lines without tests)

- **`files/folder.rs`** (new): the format, pure, no disk and no network. `Reader` takes pieces of any length and gives
  "file", "bytes", "folder", "up", "end" or an error. The writing side is a function for each record.
- **`files/disk.rs`**, all in the pool with the guard, like the rest:
  - `Walk` fills one buffer of 256 KiB with records, so many small files take one trip to the pool. A trip ends with the
    full buffer or after 256 entries, so a cancel is never far away. It holds one open listing for each level.
  - Each entry is looked at without following links and opened with `O_NOFOLLOW` and `O_NONBLOCK`; then the open file is
    asked again whether it is a regular one. Exactly the announced bytes are sent: a file that became longer is cut, one
    that became shorter ends the transfer. An entry that is gone meanwhile is left out and counted. So are our own
    `.deskweave-*.part`.
  - `Tree` receives. It makes `.deskweave-<16 hex>.part/` in the receive folder, opens it and keeps a lock on it. Every
    file and folder in it is made with "must be new"; if that says "exists", the next number is tried. Each file gets
    the mark of a received file (quarantine on a Mac).
  - **The end:** `create_dir` claims the final name, or the next free one. Then `rename` puts the hidden folder over
    our own empty one. If somebody has put something into it meanwhile, `rename` fails, and the next number is tried. A
    plain `rename` would replace an empty folder of the user.
  - Drop deletes the hidden folder in the pool, as `Partial` does. `sweep` now also takes folders with our name that
    are a day old **and** whose lock is free: the time of the top folder does not move while files arrive deep in it.
    If the disk cannot lock, the folder stays.
- **`files/send.rs`**: `check_files` lets a folder pass if the device lists the packet. It does not look into it. A
  folder is then an item between the files, sent in their order.
- **`files/mod.rs`**: the packet becomes an `Entry` with a mark "folder" in the same queue, with the same one connection
  ahead. `Received` gets the path of the folder and its bytes. New in the status: `skipped`, how many were left out.
- **`packet.rs`, `payload.rs`**: the size becomes an `Option<u64>` in `with_payload_info` and `accept_peer`. Today it has no
  sign and cannot say `-1`. `None` is written as `-1`; images and files go on giving a number.
- **`name.rs`**: `clean_name` gets the choice to keep a dot at the start. **`features.rs`**: the packet in both lists.
  **`devices.rs`**: it goes where the share packets go.
- **`bin/deskweave.rs`**: "sent Photos (2 links left out)". The text "folders cannot be sent yet" goes.
- Documents: `protocol.md`, `features.md`, `07-files.md` (its line about folders), wiki.

## Part 2: the window and the menus (about 200 lines)

- "Send a folder" next to "Send files". `chooser.rs` can already ask for one folder, with the portal and on a Mac. It
  needs a title of its own, today that is the one of the receive folder.
- `main.rs`: `ask_for` reads the length of each path; for a folder that is no size, so none is shown. The rest of a
  broken transfer is counted in items, so a folder is offered again as a whole.
- "Show in folder" asks `is_file` in two places of `chooser.rs`: now "is it there".
- `files/menus.rs`: Nemo gets `Extensions=any;` in place of `nodirs`, Dolphin `inode/directory` in addition. Nautilus and
  Caja pass folders already. The menus of an older version are replaced at the start, as today.
- **Words** (`words.rs`, the list in the test of `answers.rs`, the list in `06-window.md`):
  - `is_folder`: "This device cannot take folders. Choose the files in it." It has the same key and a new text.
  - `folder_too_big` (new): "This folder is too big. More than 1 000 000 files, or too many folders in each other."
  - the line for `skipped`. The existing `left_out` stays: it is about a full queue.

## Limits against a hostile peer

- Depth 100, 1 000 000 entries, 16 TiB in total, 30 s of silence. The sender finds the first three while counting, so
  the user hears it before anything is sent. The receiver counts for itself and believes nothing.
- Free space and free inodes are checked with the announced numbers, then every 16 MiB and every 1000 entries.
- **Long paths:** a system takes at most 4096 bytes (Linux) or 1024 (Mac). What is longer ends the transfer with
  `folder_too_big`, on the side where it happens. Nothing is cut.
- Nothing is written through a link: the hidden folder is ours and new, no record makes a link, and "must be new"
  refuses one. Other programs of the same user are not an attacker (07).
- One folder at a time for each device, in the queue of the files. Nothing starts by itself. Logs have no names.

## Budgets

- At rest nothing new: no thread, timer or wake-up.
- At most 2 MiB more memory for a folder of any size. At most 45 KiB more in `deskweaved`, 10 KiB in the window.
- For information: 20 000 files of 1 KiB between two daemons on loopback. Aim: under 10 s on an SSD.

## Tests

| What | How |
|---|---|
| Format | there and back in pieces of 1 byte and of 256 KiB; cut at every byte; each forbidden name and record; random bytes never panic |
| Walk | hidden and empty files, empty folders, umlauts, a link to `/etc`, a link to the folder above, a pipe (does not hang), a file without rights, one that shrinks, grows or goes away, the chosen folder as a link, a `.part` of ours |
| Receiving | `a` and `A` where the disk does not tell them apart, `a:b` and `a_b`, 100 levels and 101, a path that is too long, more entries and bytes than announced |
| The final name | taken by a file, by a full folder, by an **empty** folder, by a dangling link; taken between claim and `rename` |
| Two daemons | files and folders in one batch; cancel on each side, unpairing, feature off, full disk, no inodes, a killed daemon half-way: nothing is left, or the next start removes it. `sweep` leaves a locked folder alone. The slow disk of 07 |
| Other devices | KDE Connect and a phone: refused, nothing was sent, files still go. The number `-1` against the size of an image |
| Window | the button, the texts, the rest after a broken folder. Menus: the new entries, for a folder and for both together |
| Mac on GitHub | names, quarantine on a file deep inside, the lock on a folder |

**By hand, from the window, part 2:** a photo folder and a project folder, in both ways; cancel in the middle; the same
folder twice; a folder from the menu of the file manager.

## Left out, and why

- **Merging into a folder that is there, or going on after a break.** Both need rules for files that differ. That
  would be synchronising, not sending.
- **Compressing.** Photos and videos gain nothing, and it costs a dependency and processor time.
- **Links as links.** They may point out of the folder; a link from somebody else is a way out of the receive folder.
- **A folder for a phone,** as a zip file: later, if somebody asks.

## Open question

Scripts in a project folder lose their execute bit, as every received file does. Proposal: it stays so; the rule
protects more people than it disturbs.
