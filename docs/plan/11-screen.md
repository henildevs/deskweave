# 11: See the other screen

First only looking. Using the other computer from here is a plan of its own (11j). Local network only, but nothing here takes a device for its address, so
the internet stays possible.

The numbers come from trials on rented machines and in containers, without a real graphics card or a real Wi-Fi. TwinDesk: behaviour only, no code (issue 60).
Nothing of this is built yet.

## What a person sees

1. On the page of a computer: "See its screen". If the other computer does not allow it, the page says where to turn it on there.
2. There: "MacBook wants to see this screen. It sees everything on it, messages and passwords too." with **Once**, **Always**, **No**. No button stands out.
   If the app is closed, the service opens it with this question.
3. A view in the colour of that computer opens. Its bar says "You are looking", with full screen and Close.
4. The computer that is seen says so the whole time, in the app, on the map and in the menu of the icon: "MacBook sees this screen", with Stop.
5. If there is no picture, a sentence says why. Never a bare black picture.

## Decisions

| Topic | Decision | Why |
|---|---|---|
| Program | One new one, `deskweave-media`, for both ends: `show` takes the picture, `view` shows it. The service starts it, and it lives only while somebody looks | A crash ends the picture; mouse, clipboard and files go on. The service, which always runs, gets nothing heavy. To start the service's own file once more would save about 1.5 MB, but a Mac takes such a process for the app itself (plan 18b) |
| How a picture is made | Our own changed tiles, 64 x 64, **without loss**, LZ4, and "copy from there" for what scrolled up or down | Text is exact, colour included. 2 to 5 ms for a picture at 1920 x 1080, H.264 in software 6 to 18. 12 KB of Rust, no system library, no patents |
| H.264 | Later (11i), only by the graphics card and only for large moving parts, if both have it. Never in software | A film on the whole screen would need 25 to 35 MB/s with tiles (estimated) |
| The way | QUIC (`quinn`), one stream for each part of a picture, a fixed window of 1 MB. Only in `deskweave-media`, never in the service | See the table below. It costs 0.42 MB. Its library had 12 security reports in all, 10 of them this year, so updates come quickly, and the process is fenced |
| WebRTC (`str0m`) | No | 3.4 MB, and the slowest in the trial |
| The view | `winit` and `softbuffer`, not Slint | 8 % of a core instead of 43 at 60 pictures a second. On macOS and Windows not measured yet |
| The pointer | On Linux beside the picture, as shape and place, and the view draws it. On macOS and Windows in the picture until 11j | Beside it, moving it alone costs no picture. In it, it costs one or two tiles, and the system does the work |
| Heavy parts of a system (PipeWire, ScreenCaptureKit, Direct3D) | Only in `deskweave-media`, PipeWire loaded at run time | Without PipeWire everything else still works |
| Several at once | One session on a computer, in one direction. Everybody else hears "busy" | |
| Which display | The main one, until 11h lets people choose. Where the desktop or macOS lets the person choose, that one | |
| Screen switched off, sleep | Looking keeps no screen on | |
| Phones | No | |

**Why not TLS over TCP, which we have.** Time from a change until it is there, in ms, median / 95 % / worst, with made-up pictures of about 10 Mbit/s:

| Network | QUIC, fixed window | TCP |
|---|---|---|
| Cable | 2 / 4 / 11 | 2 / 4 / 12 |
| 1 % loss | 8 / 20 / 41 | 13 / 148 / 567 |
| 3 % loss | 36 / 99 / 205 | 77 / 270 / 687 |
| 5 % loss | 89 / 224 / 429 | 207 / 698 / 3511 |
| Losses in bursts | 16 / 44 / 298 | 771 / 6362 / 8064, and at the end nothing more came |

Real Wi-Fi repeats most losses itself, so it lies between the first two rows most of the time. But the last rows are what people call "it hangs".

## Who does what

```mermaid
sequenceDiagram
    participant SA as Service A
    participant MA as view at A
    participant MB as show at B
    participant SB as Service B
    participant PB as Person at B
    SA->>SB: ask, number 7 (paired link)
    SB->>SA: asking
    SB->>PB: Question, or "always"
    PB->>SB: Once
    SB->>PB: Sign: A sees this screen, Stop
    SB->>MB: Starts it, with a UDP socket
    MB->>SB: Public key for this one time
    SB->>SA: yes, 7: port, key
    SA->>MA: Starts it, with a UDP socket, port and key of B
    MA->>SA: Public key for this one time
    SA->>SB: key, 7: port, key
    SB->>MB: Port and key of A. Only now it takes a picture
    MB->>MA: QUIC: B calls, both check the key
    MB->>MA: Pictures, while something changes
    MA->>MB: "Picture 12 is drawn"
    Note over SA,SB: Any end: the service closes the line and kills what is left after 1 s
```

- **The service of B** decides, asks, shows the sign, and starts and ends `show`. **The service of A** starts and ends `view`.
- Service and `deskweave-media` are tied by a private line, one line of JSON for each message, as `mac_icon.rs` does it. When the service ends, a thread of its own in
  `deskweave-media` hears the end of the line and stops the process. On Linux also `PR_SET_PDEATHSIG`, on Windows a job object that kills on close.
- **The keys.** Each side makes a P-256 key with ring for one session. The services exchange the public halves over the paired link. Each side takes only this one key
  (RFC 7250, in rustls). B is the TLS client, although A asks: so B knows whom it talks to before the first picture leaves. A call that fails does not use the session up.
- **The firewall.** The services open the UDP sockets, on the ports for files, and hand them over. Both ends send first, so that the answers come through where only
  outgoing packets are allowed. Neither was tried on Windows or macOS: **that is the first thing in 11b.** If it fails there, Windows asks once more, for `deskweave-media`.
- **On a Mac** `deskweave-media` lies in a bundle of its own in `Contents/Helpers`, as `deskweave-icon` does. macOS then asks for the permission of Weave, tried.

## The packets on the paired link

Two types, because the gate of the rights goes by the type:

| Type | From | `do` | With |
|---|---|---|---|
| `deskweave.screen.look` | who looks | `ask` | |
| | | `key` | port, public key |
| | | `end` | why |
| `deskweave.screen.show` | who is seen | `asking` | the question is open |
| | | `yes` | port, public key |
| | | `no` | `no`, `busy`, `locked`, `off`, `permission`, `no_sign`, `nothing_to_show` |
| | | `end` | why |

Each one carries the number of the attempt, given by who looks. A packet with an older number is ignored. An older Weave does not name the types, so the page says that the other computer needs this version.

**Time limits.** No `asking` or `no` within 5 s: "does not answer". The question: 30 s, then it is a no. A question of the desktop or of macOS: 60 s. From `yes` to the connection: 10 s.
"Close" at A during the question closes it at B, too.

## The messages between the two ends

Length (4 bytes), kind (1 byte), content, in network order.

| From B | Content | Limit at A |
|---|---|---|
| Size | width, height, scale | 1 to 8192 each side, at most 4 a second |
| Part | number of the picture, last part or not, then tiles: *copy*, *same colour*, *LZ4*, *half size* (11e) | each tile gives exactly its size, all tiles of a picture together at most the pixels of the screen; else the session ends |
| Pointer | place, or shape at most 384 x 384 with its hot spot inside | 200 a second |
| Alive | | |

| From A | Content | Limit at B |
|---|---|---|
| Drawn | number of the picture. Only after the view has drawn it | never raises the rate above the measured one |
| Seen | the view is visible or not | |
| Alive | | |

**The rule for sending.**

- *Rate*: bytes by time of each confirmed picture of 10 KB or more, a quarter of each new value. It begins at 20 Mbit/s. *Way*: the shortest time from sending to "Drawn" in the last 10 s.
- A new part is made only while what is not confirmed is less than *rate x (way + 25 ms)*. One part is at most *rate x 50 ms*. So nothing piles up in the kernel, the router or the view.
- What changes meanwhile goes into the next picture. A picture is shown when its last part is there.
- **Alive** goes both ways every 2 s if nothing else did. It is the only thing that is sent at rest, and only while a view is open. Silence means that no bytes came at all, not
  that no picture was completed.

## What must hold

| | Rule | Test |
|---|---|---|
| S1 | `Features::allows` and the policy decide, in the service, both ways | forbidden at one side, at the other, by the policy |
| S2 | The name in the question is that of the pairing. After a no: 60 s, then longer each time | flood of questions; strange letters in a name |
| S3 | **Who asks cannot answer.** While the question is open, no other computer moves the mouse or types here, also while the desktop or macOS asks. The buttons count only 0.5 s after they are there. A computer without a mouse and keyboard of its own cannot say yes, and the sentence at A says so | the asking computer clicks and presses Enter |
| S4 | "Always" is set only as the answer to an open question. The page of the computer shows it and can only take it away. No command of `deskweave` sets it or answers | |
| S5 | The sign is there before the first picture. It counts as there if the panel shows our icon, or the app is open. If the icon is not shown, the service opens the app, and closing the app then ends the picture. If neither works: `no_sign`, no picture | no icon; the app killed. If the service is killed, the capture ends within 1 s |
| S6 | Nobody looks: no sign, no process, no permission in use. A view that is hidden, where the system says so, stops the capture at once. After 30 s the session ends, and A has to press again | GNOME's own sign stays 5 s |
| S7 | Stop works within 1 s without network and without the view: else the process is killed | an end that never answers |
| S8 | **A lock, another user, logout or sleep always ends the session** within 1 s. After the unlock A presses again, and "always" answers without a question. Where nothing tells us about a lock (sway, some lockers on X11), the lock screen itself may be seen, but never what is behind it | each desktop, and the list in `scripts/x11-lockers.sh` |
| S9 | Unpaired, forbidden, turned off, or the link lost or replaced: it ends. With the first three "always" and the token of the desktop are forgotten. A changed policy counts after a restart, as everywhere | while it runs, and after a restart |
| S10 | Silence: after 3 s the picture gets darker and says so, after 10 s it ends | cable pulled; a large picture on a slow way must not end it |
| S11 | The shared display goes away: it ends. Never another one by itself | |
| S12 | Full screen only by a press of the person who looks. Escape always leaves it, and the name of the computer stands there for a moment | |
| S13 | No picture, title or token in a log. No core dump of `deskweave-media` | |
| S14 | A fence around `deskweave-media view`. Linux: Landlock without files, seccomp against new sockets and programs (11c, tried). macOS: the App Sandbox (11f). Windows: a job without children and a restricted token (11g). The last two were not tried | open a file from inside |

**What a fence does not do:** on X11 every program can read all keys and type, also this one. Until 11f and 11g a broken view on a Mac or Windows can do what the person can.

What cannot be prevented stands in the wiki: a photo of the screen, and that on X11 no window can keep itself out of the picture.

## What is special on each system

| System | Capture | What a person meets |
|---|---|---|
| X11, sway, labwc | nothing to ask | Only our own question and sign |
| GNOME, KDE | portal; `persist_mode` 2 with the newest token only for "Always" | The desktop asks once more: with "Once" each time, with "Always" the first time |
| macOS 14 and later, "Once" | the chooser of macOS (`SCContentSharingPicker`) | Our question, because only that one names who asks. Then macOS lets the person choose the screen. No permission |
| macOS 13, and "Always" on every macOS | the permission "Screen & System Audio Recording" | Once a way through System Settings, and about every 30 days macOS asks again. The app says so before "Always" is chosen. It belongs to Weave and stays after an update, as the certificate stays the same |
| Windows 11 | Windows.Graphics.Capture, through memory, with the crate `windows` in the version of the app | A yellow border around the shared screen. We leave it on: one more honest sign, and not in the picture |

- **Windows goes on filming the desktop behind the lock** and behind the question for administrator rights. So we end it ourselves: at the notification of the
  session, and after a look at the desktop in front before each picture leaves. Nothing in the service does that today.
- **macOS already films while its second question is still open.** No picture leaves before it is answered; where no answer can be seen, the sign is there and says who looks.
- The tests cannot reach: the way through System Settings, Retina, two real screens, a real graphics card, HDR, the lock on Windows 11, macOS 13 and 27. The owner tries what they have; the rest is
  named as not tried.

## Switches

- Cargo feature `screen`. **Not in `full` until 11g is done**, so no release has half of it, and until then the installers do not contain `deskweave-media`. CI builds and tests it from 11a on.
- Two rights for each device, **off as all others**: `screen-look` (it may ask to see this screen) and `screen-show` (this computer may ask to see its screen). The administrator can lock both.
- "Always" is a mark beside the right, never set by default. It is saved without a new link, because a changed right closes the link, and with it the session just allowed.

## Budgets

| | Now | With `screen` |
|---|---|---|
| Service, Linux / Windows / Mac | 4.27 / 2.60 / 2.57 MB | + 0.08 MB, only question, rights and starting. Memory the same |
| App, Linux | 9.7 MB | + 0.15 MB |
| `deskweave-media` on disk | | at most 3.5 MB, about 1.5 MB more in each download. The limit of the Windows installer goes from 4 to 5.5 MiB in 11g, for this |
| Its memory, 1920 x 1080 | | 40 MB of its own at each end |
| Its processor time at B, 30 pictures a second | | typing 10 %, scrolling 20 % of a core; set anew in 11c for each kind of capture, measured with our profile. `lz4_flex` is built for speed, not for size |
| At rest while somebody looks | | one small packet every 2 s |

A build without the feature stays as small as today.

## Steps

| Step | What | Done when |
|---|---|---|
| **11a** | Linux, macOS, Windows: rights, question, "always", sign, Stop, all sentences. No process and no picture: after the yes it says "nothing to show" | S1 to S5 and S9 have tests, also with the app closed and without an icon |
| **11b** | All three: `deskweave-media`, its line, the sockets handed over (tried first), keys, QUIC, every end, and the view, with a made-up picture | S7, S10, S13. An hour of running without a standstill |
| **11c** | Linux: X11 (DAMAGE, MIT-SHM), sway and labwc (`ext-image-copy-capture`, else `wlr-screencopy`). Tiles, the rule for sending, pointer, fence | A pattern of one-pixel lines arrives exactly. S8, S14. With 5 % loss and with bursts no change comes later than 1 s. The mouse of Weave is not slower while a window moves in the view |
| **11d** | GNOME and KDE: portal, its token, PipeWire loaded at run time | The desktop asks as often as the table says. Its sign goes when nobody looks |
| **11e** | Fit to the view, scaled screens, full screen, change of size; busy tiles at half size, fewer pictures on a slow way or computer, and the sentence why | 125 %, 150 %, 200 %, a large screen on a small laptop; 5 Mbit/s stays usable |
| **11f** | macOS: chooser, permission, sandbox | S8; the permission survives an update |
| **11g** | Windows: capture, lock, fence. Then `screen` comes into `full` and `deskweave-media` into the installers | A lock and another desktop in front end the picture within 1 s |
| **11h** | Choosing one of several displays, also rotated ones and those left of zero | |
| **11i** | The graphics card for large moving parts | A film on the whole screen, both have it |
| **11j** | Using the other computer from here: a plan of its own | |

Each step is a pull request or two, reviewed for all four roles. 11a and 11b also change `docs/protocol.md` and `docs/features.md`. After 11c and 11g the owner tries it on real computers.
