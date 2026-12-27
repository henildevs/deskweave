# 11: See the other screen

First step of screen sharing: only looking. Control of the other computer is a second step (11h). Local network only, but nothing here takes a device for its address, so
the internet stays possible.

The numbers come from trials on rented machines and in containers, without a real graphics card or a real Wi-Fi. TwinDesk: behaviour only, no code (issue 60).

## What a person sees

1. On the page of a computer: "See its screen".
2. There: "MacBook wants to see this screen. It sees everything on it, messages and passwords too." with **Once**, **Always**, **No**. No button stands out.
3. A view in the colour of that computer opens. Its bar says "You are looking", with full screen and Close.
4. The computer that is seen says so the whole time, in the app, on the map and in the menu of the icon: "MacBook sees this screen", with Stop.
5. If there is no picture, a sentence says why: nobody has answered, no, slow, not here, locked, no permission, turned off. Never a bare black picture.

## Decisions

| Topic | Decision | Why |
|---|---|---|
| Programs | No new one. The service starts **its own file** once more for the picture (`deskweaved picture`), and the file of the app once more for the view | A program of its own would be some 3 MB more, most of it there already. The same file is also the same program for a firewall and for the permissions of macOS |
| Processes | They live only while somebody looks. The service itself holds no picture, and at rest nothing is started | A crash ends the picture; mouse, clipboard and files go on |
| How a picture is made | Our own changed tiles, 64 x 64, **without loss**, LZ4, and "copy from there" for what scrolled | Text is exact, colour included. 2 to 5 ms for a picture at 1920 x 1080, H.264 in software 9 to 18. 12 KB of Rust, no system library, no patents |
| H.264 | Later (11g), only by the graphics card and only for large moving parts, if both have it. Never in software | A film on the whole screen would need 25 to 35 MB/s with tiles (estimated) |
| The way | TLS 1.3 over TCP, on the ports for files, at most two pictures not confirmed | We have it, it adds nothing, and the firewall knows the ports. QUIC was better in a trial with losses (95 % of the changes within 20 ms instead of 148 at 1 % loss, 99 instead of 270 at 3 %) and costs 0.42 MB. Real Wi-Fi repeats most losses itself, so 11e measures again and decides. The messages are the same for both |
| WebRTC (`str0m`) | No | 3.4 MB, and the slowest of all in the trial |
| The view | `winit` and `softbuffer`, which the app has already, not Slint | 8 % of a core instead of 43 at 60 pictures a second |
| The pointer | On Linux beside the picture, as shape and place, and the view draws it. On macOS and Windows in the picture until 11h | Beside it, moving it alone costs no picture. In it, it costs one or two tiles, and the system does the work |
| Heavy parts of a system (PipeWire, ScreenCaptureKit, AppKit, Direct3D) | Loaded by the `picture` process when it needs them, never linked in the ordinary way | It is the same file as the service, whose memory must not grow |
| Rest | Nothing moves: nothing is sent, and nobody wakes up | |
| How many look | One device at a time. The next one hears "somebody else is looking" | Later more, each named by itself |
| Which display | The main one, until 11f lets people choose. Where the desktop or macOS lets the person choose, that one | |
| Screen switched off, sleep | Looking keeps no screen on | |
| Phones | No | |

## Who does what

```mermaid
sequenceDiagram
    participant A as App at A
    participant SA as Service A
    participant SB as Service B
    participant PB as Person at B
    A->>SA: See the screen of B
    SA->>SB: May I look? (paired link)
    SB->>PB: Question, or "always"
    PB->>SB: Once
    SB->>PB: Sign: A sees this screen, Stop
    SB->>SB: Starts "picture", gives it one connection
    SB->>SA: Yes: port and one-time key
    SA->>SA: Starts "picture" and the view
    Note over SA,SB: TLS between the two "picture" processes, each with a key for this one time
    SB->>SA: Pictures, while something changes
    SA->>SB: "Picture 7 is here"
    Note over SA,SB: Stop, lock, unpaired, forbidden, link lost: both end within a second
```

- **The service of B** decides, asks, shows the sign, opens the port, takes one connection from the address of that link, and hands it to its `picture` process.
- **`picture` at B** captures, makes tiles and sends. It has no key of a device, only its own for this one time.
- **`picture` at A** speaks TLS, checks all limits, and hands the tiles to the view over a pair of sockets. **It draws nothing.**
- **The view at A** is the file of the app. It has no network, no key, and no way to the service but "closed" and "full screen". So whoever breaks it with a bad picture
  gets nowhere.
- Each pair of processes is tied by a pair of sockets, one line of JSON for each message, as `mac_icon.rs` does it. When the service ends, they hear the end of
  the line in a thread of its own and stop. On Linux also `PR_SET_PDEATHSIG`, on Windows a job object.

**The keys.** Each `picture` makes a P-256 key with ring for one time. The services exchange the public halves over the paired link. TLS takes only this one key on both
sides (RFC 7250, in rustls). B is the TLS client, although A calls: so B knows whom it talks to before the first picture leaves.

## The packets on the paired link

`deskweave.screen` in the lists of capabilities, only for a device that may use it. With `do`:

| `do` | From | With |
|---|---|---|
| `ask` | A | a number for this attempt |
| `asking` | B | the question is open |
| `yes` | B | port, public key |
| `key` | A | public key. B lets nobody in before |
| `no` | B | why: `no`, `busy`, `locked`, `off`, `permission`, `policy`, `nothing_to_show` |
| `end` | both | why |

An answer to an older number is ignored. An older Weave does not list the name, so the row "See its screen" is not there, and the page says that the other computer needs this version.

## The messages between the two `picture` processes

Length (4 bytes), kind (1 byte), content. All numbers in network order.

| From B | Content | Limit at A |
|---|---|---|
| Size | width, height, scale | 1 to 8192 each side, at most 4 a second |
| Picture | number, then tiles: *copy* from a place, *same colour*, *LZ4*, *half size* (11e) | 40 MB; each tile gives exactly its size or the connection ends |
| Pointer | place, or shape at most 384 x 384 with its hot spot inside | 200 a second |
| Note | slow, no change of the display, locked | |

| From A | Content | Limit at B |
|---|---|---|
| Here | number of the picture, and how long it waited | never raises the rate above the measured one |
| Whole | a whole picture, please | 2 a second |
| Seen | the view is visible or not | |

**The rule for sending:** a new picture is made only if at most one is not confirmed, or two on a long way, and if what is under way is less than *rate x (shortest way + 25 ms)*.
What changes meanwhile goes into the next picture. So nothing queues up, and after a gap the newest state comes first.

## What must hold

| | Rule | Test |
|---|---|---|
| S1 | `Features::allows` and the policy decide, in the service, both ways | forbidden at one side, at the other, by the policy |
| S2 | The name in the question is that of the pairing. 30 s without an answer is a no. After a no: 60 s, then longer each time | flood of questions; strange letters in a name |
| S3 | **Who asks cannot answer.** While the question is open, no other computer moves the mouse or types here, also while the desktop or macOS asks. The buttons count only 0.5 s after they are there | the asking computer clicks and presses Enter |
| S4 | "Always" is set only at the computer that is seen, stands on its page, and goes with one press. It is about looking only | |
| S5 | The sign is there before the first picture, and until the capture has ended. No sign possible: no picture | each process killed at each moment |
| S6 | Nobody looks: no sign, no process, no permission in use. View hidden: capture stops at once; after 30 s the session of the desktop closes, so that its own sign goes | GNOME, KDE. GNOME's sign stays 5 s by itself |
| S7 | Stop works within 1 s without network and without the view: else the process is killed | a view that never answers |
| S8 | Lock, another user, logout, sleep: no picture after 1 s. After the unlock it goes on only with "always"; else it asks again | each desktop |
| S9 | Unpaired, forbidden, turned off, policy: it ends, and "always" and the token of the desktop are forgotten | while it runs, and after a restart |
| S10 | The other side is silent: after 3 s the picture gets darker and says so, after 10 s it ends | cable pulled |
| S11 | The shared display goes away: it ends. Never another one by itself | |
| S12 | Full screen only by a press of the person who looks. Escape always leaves it, and the name of the computer stands there for a moment | |
| S13 | No picture, title or token in a log. No core dump of these processes | |
| S14 | Fence, Linux from 11b: Landlock without files, seccomp against new sockets and programs, for `picture` at A and for the view | open a file from inside |

What cannot be prevented stands in the wiki: a photo of the screen, and that on X11 no window can keep itself out of the picture.

## What is special on each system

| System | Capture | What a person meets |
|---|---|---|
| X11, sway, labwc | nothing to ask | Only our own question and sign |
| GNOME, KDE | portal; `persist_mode` 2 with the newest token only for "Always" | The desktop asks once more, at the first time or each time with "Once" |
| macOS 14 and later, "Once" | the chooser of macOS (`SCContentSharingPicker`) | Our question, because only that one names who asks. Then macOS lets the person choose the screen. No permission |
| macOS 13, and "Always" on every macOS | the permission "Screen & System Audio Recording" | Once a way through System Settings, and about every 30 days macOS asks again. The app says so before "Always" is chosen. It belongs to Weave and stays after an update, as the certificate stays the same |
| Windows 11 | Windows.Graphics.Capture, through memory | A yellow border around the shared screen. We leave it on: it is one more honest sign, and not in the picture |

- **Windows goes on filming the desktop behind the lock** and behind the question for administrator rights. So we must end it ourselves, before S8 can hold: the notification of the
  session, and a look which desktop is in front before each picture leaves.
- **macOS already films while its second question is still open.** So nothing leaves before the first picture that comes after the answer; where no answer can be seen, the
  sign is there and says who looks.
- The tests cannot reach: the way through System Settings, Retina, two real screens, a real graphics card, HDR, the lock on Windows 11, macOS 13 and 27. The owner tries what they have; the rest is
  named as not tried.

## Switches

- Cargo feature `screen`. **Not in `full` until 11d is done**, so no release has half of it. CI builds and tests it from 11a on.
- Runtime switch `screen`, off means: not in the capabilities, no process, no port. Two rights for each device: `screen-look` (it may ask to see this one) and
  `screen-show` (this one may look at it). Both on for a new computer, as each look is asked for; the administrator can lock both.
- "Always" is a mark of its own beside the right, never set by default.

## Budgets

| | Now | Limit with `screen` |
|---|---|---|
| Service, Linux / Windows / Mac | 4.27 / 2.60 / 2.57 MB | + 0.35 MB each, measured in each step |
| App, Linux | 9.7 MB | + 0.15 MB |
| Memory of the service | 7 MB | the same |
| Memory of `picture` at B, 1920 x 1080 | | 40 MB |
| Processor at B, typing / scrolling | | 6 % / 12 % of a core at 30 pictures a second |
| At rest while somebody looks | | nothing sent for 30 s, no measurable processor time |

A build without the feature stays as small as today, and the check for the smallest build shows it.

## Steps

| Step | What | Done when |
|---|---|---|
| **11a** | Asking, yes, always, no, the sign, Stop, both processes, the keys, all ends. The picture is a made-up one | S1 to S5, S7, S9, S10 have tests; both computers say the right sentence in each case |
| **11b** | Linux: X11 (DAMAGE, MIT-SHM), sway and labwc (`ext-image-copy-capture`, else `wlr-screencopy`). Tiles, pointer, the view, the fence | A pattern of one-pixel lines arrives exactly. Rest is silent. Lock ends it |
| **11c** | GNOME and KDE: portal, its token, PipeWire loaded at run time | The desktop asks once. Its sign goes when nobody looks |
| **11d** | macOS and Windows, each a change of its own | A lock and another desktop in front end the picture within 1 s; the permission survives an update. Then `screen` comes into `full` |
| **11e** | Bad networks and weak computers: busy tiles at half size, fewer pictures, the sentence why. TCP and QUIC side by side, hours of running | No delay above 1 s at 3 % loss, or QUIC replaces TCP |
| **11f** | Several displays, scaled ones, fit and 1:1, full screen, change of size | 125 %, 150 %, 200 %, rotated, one left of zero |
| **11g** | The graphics card for large moving parts | A film on the whole screen, both have it |
| **11h** | Control, a plan of its own | |

Each step is a pull request or two, reviewed for all four roles. After 11b and 11d the owner tries it on real computers.
