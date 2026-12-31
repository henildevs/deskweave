# 18b: The icon in the menu bar of a Mac

Revision 2, 25 December 2026, after the review of the plan (its tries are named "review"). Needs 06d (the icon on Linux), 18a (the disk image) and
19 (the icon on Windows). A number in brackets such as (R2) names a run on GitHub's Macs, see "Tried". What was not tried says so.

## Goal

A Mac shows the W in its menu bar, as Linux and Windows do beside the clock: how things are, and the menu with "Bring the pointer back", "Turn off
for now", "Open Weave" and "Quit". Turned off, it costs nothing. The service, which carries mouse and keyboard, stays as small and as safe as it is.

## Decided: the icon is a small program of its own

**In plain words.** To put something into the menu bar, a program has to load a large part of macOS, the one for apps with buttons and menus. The
service of Weave does not need that part and is small because of it: 4 MB. If the service drew the icon itself, it would need 23 MB for as long as it
runs, also after the icon was turned off. So the service starts a second, tiny program that can do only one thing: show the W and its menu. The
service tells it what to show, and it tells the service what was clicked. If that program breaks or hangs, only the W is gone. Mouse, clipboard and
files go on. If you turn the icon off, the program ends, and its memory is free again. On Linux and Windows the service shows the icon itself: what
they need for it is small.

| macOS 26, Intel, at rest, icon on | Service: all / own memory | Icon: all / own memory | Threads in the service | If the part of macOS for menus breaks |
|---|---|---|---|---|
| Today, without an icon | 3.9 / 1.1 MB | none | 1 | |
| (a) In the service, on its main thread; the rest moves to a second one | **22.5 / 5.0 MB**, limit was 8 then | none | 4 | mouse, keyboard and files stop, too |
| **(b) A program of its own, started by the service** | **4.1 / 1.2 MB** | 21 / **4.8 MB** | **1** | only the W is gone |

"All" also counts what macOS shares between programs. "Own" is what this program alone needs (`footprint`). The others (R2, R7, R8):

| | Service without an icon | (a) | (b): service, icon | The icon after its menu was open |
|---|---|---|---|---|
| macOS 15, Intel | 3.2 / 1.0 MB | 18.1 / 4.7 | 3.4 / 1.2, 17 / 4.5 | 20 / 6.6 |
| macOS 26, Intel | 3.9 / 1.1 MB | 22.5 / 5.0 | 4.1 / 1.2, 21 / 4.8 | 27 / 7.6 |
| macOS 15, Apple silicon | not measured | not measured | 5.1 / 2.5, 25 / 7.3 | 29 / 9.1 |

| | (a) in the service | (b) a program of its own |
|---|---|---|
| Processor in 30 s at rest | 0.1 to 0.4 ms | service 0, icon 0.2 to 17 ms |
| Until the service answers after its start (three tries, macOS 26) | 288 to 411 ms, today 98 to 107 | 112 to 195 ms |
| Until the W is seen | 0.4 to 1.6 s | 0.3 to 0.8 s |
| On the disk, for each kind of processor | + 0.1 MB | + 0.4 MB |
| Turned off | the memory stays, as far as we know: macOS does not unload that part | the program ends: nothing is left (R2) |
| The driving test, with the menu open | passes | passes (R2, R6, R7, R9), see "Tried" |

(a) breaks the limit of the service three times over, so it is out. **The honest price of (b):** a Mac with the icon on needs 5 to 10 MB more. That is as
much as (a), only not in the service. On Intel, where CI looks, it is 4.8 MB at rest and 9 MB after a hundred openings of the menu, 9.8 MB after a thousand (31 MB with all that is
shared); on Apple silicon 7.3 MB at rest and 9.1 MB after one opening. Nothing smaller does the job:

| Tried or read | Result |
|---|---|
| The icon without its menu, or another kind of program | saves 0.1 to 0.3 MB (R1) |
| Without `NSApplication`, only the bare loop | saves 0.2 MB, and then **a click opens no menu** (R4) |
| A setting for the memory allocator, `MallocNanoZone=0` | saves 0.1 to 0.5 MB for one line, so we take it (R1) |
| One more, `MallocSpaceEfficient=1` (30 December) | saves 1.0 to 3.0 MB at rest and 1.3 to 4.0 MB after the menu was open, so we take it, too (R12) |
| Filling the menu only when it is opened | saves 0.3 MB, but then it may change while it is open (R12) |
| A control for the Control Center (WidgetKit) | only read: must be written in Swift as an extension, people have to add it by hand, and it has no menu |
| The app itself, always open | needs 16 MB (plan 06) and has a Dock icon |

**Why Apple silicon needs more (R12).** What the icon asks for is the same everywhere, 2.4 MB. But a page of memory has 16 KiB there and 4 KiB on Intel, and
on macOS 26 more than half of what macOS set aside for the icon stayed empty. With the setting less does. Own memory of the icon in the finished app, middle of
12 rounds (macOS 26 on Intel: 20), in MiB:

| | At rest, before | now | After the menu was open 4 times, before | now |
|---|---|---|---|---|
| macOS 15, Intel | 5.8 | 4.6 | 7.2 | 5.3 |
| macOS 26, Intel | 5.8 | 4.5 | 8.4 | 5.9 |
| macOS 15, Apple silicon | 8.7 | 7.7 | 9.8 | 8.5 |
| macOS 26, Apple silicon | 10.2 | 7.2 | 12.7 | 8.8 |

Processor time, in turns with the icon without the setting: the same within the noise at the start and for a changing icon. At rest on macOS 26 with Intel it
is usually about 0.2 ms more in 30 s (29 of 36 rounds); four rounds had 6 to 34 ms more. Opening the menu again takes +1 ms (-2 to +4) with Apple silicon and +4 ms (-1 to +9) with Intel, of about 60.

Apple's manual does not name the setting, as with `MallocNanoZone`. If macOS drops it one day, only the saving is gone.

### Why it gets a bundle of its own

The first idea was lighter: the same file, `deskweaved --icon`, no new program. **It works, and it is wrong** (R6). macOS takes a program that
lies in `Weave.app/Contents/MacOS` and shows something for Weave itself. While the W was in the menu bar:

- a double click on Weave did not start the app. macOS told the icon instead, and counted it from then on as an app with a Dock icon;
- if the icon hung, a double click did nothing at all;
- Finder refused to replace Weave.app: "is in use".

With a folder of its own, `Weave.app/Contents/Helpers/Weave Icon.app`, and an ID of its own, `io.github.withweave.weave.icon`, all three are gone
(R6, R7, R8). Apple names `Contents/Helpers` as a place for such programs. Its `Info.plist` says `LSUIElement`: no Dock icon.

**Its name must not be "Weave".** When it was, `open -a Weave` found the icon and not the app (R7). As "Weave Icon" it does not get in the way (R8). That name
should also be the one in the list of macOS 26; we could not see that page.

## What people see

| | |
|---|---|
| Picture | the W of the other systems, drawn by `icon_view::draw` at 18 and 36 pixels, as a "template": macOS colours it itself, for light, dark and tinted bars. All six states can be told apart at both sizes (R1, R3) |
| Click | opens the menu. Apple asks for a menu there, and a double click on Weave opens the app already |
| Menu | the entries of `icon_view.rs`, no list of its own. The texts change while it is open: "Bring the pointer back" came and went (R2). "Turn off for now", "Turn on again", "Open Weave" and "Quit" did what they say, with the mouse or the keys (R10). **"Open Weave" is a double click:** the service starts `/usr/bin/open Weave.app`. The app itself cannot come back when it is hidden with Command-H, and after the yellow button the app in front would keep the keyboard (review) |
| Hint, and what VoiceOver reads | "Weave: Connected" and so on, for all states, as on Windows |
| Settings | "Icon in the menu bar", with the switch. If macOS does not show it: "macOS does not show it right now". If its program broke or is not there: "It broke. Turn it off and on again." |
| Pop-ups | none, see "Left out" |

**An open menu does not disturb the mouse.** Tried with the test that drives another computer: the pointer crosses, moves, clicks, drags, scrolls and
types there and comes home, while the menu on the Mac stays open. None of it reaches the menu, because Weave takes the events before any program (R2, R6).

**"Bring the pointer back" can hardly be clicked** while this Mac drives: its own mouse is on the other computer. The keys and the edge are the way home. The
entry stays because the list is the same everywhere, and whoever works through the accessibility interface can press it: the driving test does so once.

**Without a sign below it the W stands in the middle of the bar**, on all systems. With a sign it moves up by three pixels of 18, so that both together are in the
middle. So all states have the same optical middle, and above each sign the W is equally high.

### When the W is not there

| Case | What happens | What we do |
|---|---|---|
| The bar is full, or the menus of the app in front reach that far | macOS hides what does not fit, without a sign. It comes back by itself. We get `occlusionState` without "visible" (R1, R4). Around the notch it should be the same; no Mac at GitHub has one | the settings say "macOS does not show it right now". Nothing pops up |
| The bar hides itself (an ordinary setting), or an app fills the screen | the W hides with it. `occlusionState` says "not visible", and on macOS 15 nothing at all if the bar was hidden from the start (review) | nothing is wrong, so the settings say nothing. The icon sees that the bar itself is away: its own place is then exactly above the screen. Without room it is far to the left, and not allowed at the bottom (R11, both systems). `visibleFrame` and `currentSystemPresentationOptions` do not tell a full screen on macOS 15 |
| Turned off in System Settings, Menu Bar, "Allow in the Menu Bar" (macOS 26) | a new icon is allowed from the start. Turned off, it goes, and after a new start of Weave it stays away; allowed again, it is back within 5 s (R3, R8; in R7 not within 8 s). We changed it in the file of the setting, because the page does not open there | the same sentence. There is no official way for a program to ask, and Apple calls it people's choice. We never ask for it |
| Dragged out with Command held down | macOS 15: it does not go, because we do not allow that (`behavior` stays empty). **macOS 26 takes it out all the same and remembers it** (R4) | the same sentence. The way back should be System Settings, Menu Bar |
| macOS 27 | GitHub has no such machine. It has a menu of its own for what does not fit. Developers report there that `occlusionState` no longer tells whether an icon is seen | then the sentence does not come. Nothing else depends on it |

- `isVisible` is no help: it said yes in every case but one (R1, R3, R4).
- At the start the answer jumps between yes and no for about a second. So the icon tells the service what stayed the same for 2 s, and
  always once after its start, without waiting for macOS: if it is not allowed, or the bar is hidden, macOS does not call at all (R8, review).
- **Nothing may depend on the W.** Everything it offers is in the app, too, also "Quit Weave". Apple asks for exactly that.

## How it works

```mermaid
flowchart LR
  S["deskweaved<br/>decides what is shown"] -- "state and entries, one line of JSON" --> I["deskweave-icon<br/>shows the W and the menu"]
  I -- "shown yes or no; chosen 5" --> S
```

- **The line between them** is a pair of connected sockets that the service makes and gives the icon as its input and output. No name, no file, no
  port. That is small and simple, and **no protection**: any program of the same user can open the control socket and do more there.
- **To the icon:** `{"state":"Connected","items":[{"id":1,"label":"Connected: Laptop","enabled":false}, …]}`, only when something changed and at most four times a
  second, as on Linux. **From the icon:** `{"shown":true}`, `{"shown":false}` or `{"chosen":5}`. The service looks up the ID in the list that it sent last. An unknown
  one does nothing. A line from the icon has at most 64 bytes (`MAX_WORD`). A longer or unreadable one ends the icon.
- **Nothing waits without a limit.** While the service writes, it still hears "off", its own end and the icon. A line that the icon has not taken after 1.5 s
  (`TIME_TO_LEAVE`) counts as "hangs" and ends the icon.
- **The rule for helpers** (`docs/architecture.md`, section 3): a program that people start uses the control socket; one that the service starts for one job gets a
  private line as its input and output, one line of JSON for each message. No common code for later helpers.
- **The end:** each side ends when the line breaks. The service gives the icon 1.5 s, then it ends it (as on Windows).
- **The version** goes along as the only argument. After an update the old service would start the new icon: with another version it ends at once and
  shows nothing, until Weave is started again. The app says that already ("Another version of Weave still runs").
- **The icon** has one thread of ours, in the loop of macOS (`NSApplication`, kind `accessory`). macOS adds 2 to 5 that sleep. It hears the line through a dispatch source of
  the main queue, which also runs while a menu is open. No timer, but one for the 2 s.
- **Nothing new in the service:** no thread, no timer, no part of macOS. It waits for the line like for every other socket.
- **No new library.** `objc2`, `objc2-foundation` and `objc2-app-kit` are there for the clipboard and the dragging. More of their features are turned on, and with them comes
  `objc2-core-foundation` 0.3.2, which `Cargo.lock` has already for the app. The licences are free (MIT, or MIT, Apache-2.0 and Zlib). No code of other programs of
  this kind was looked at.
- **The switch** has all three already: Cargo feature `icon`, the settings and `deskweave feature off icon`, and the lock by an administrator (plan 05). Only the
  exceptions for macOS go. It is on from the start, as on the other systems.

## When something goes wrong

| What | What happens | Tried |
|---|---|---|
| The icon breaks | the service writes one line into its log, starts it once more after 30 s, and after that only when something changes, for example a device that comes. The settings say that it broke | by a test |
| The icon breaks each time at its start | the same, also if it works for a moment each time: it was started every 30 s for ever, first the one and then the other (two reviews) | by a test |
| The icon hangs | the service answers in 0.03 s, "Turn off for now" in 0.06 s. A double click opens the app. Turning the icon off ends it after 1.5 s | R2, R8 |
| The icon hangs, and its line is full | after 1.5 s the service ends it. "Off" and the end of the service work at once, also then. The first try waited for ever there (review) | by a test |
| The service breaks | the icon sees the broken line and is gone within a second | R2, R8 |
| The service hangs | the menu still opens, the choice waits. A double click opens the app, which says what is wrong | R8 |
| "Quit" in the menu | the service ends, and the icon with it | R10 |
| macOS or somebody ends the icon (log out, Activity Monitor) | like "breaks" | R8 |
| The program is missing | the same: "no icon in the panel" in the log, and the settings say that it broke | by a test |
| Nobody is logged in at the screen, or somebody else is | the icon asks first (`CGSessionCopyCurrentDictionary`) and ends quietly if there is no screen or if `kCGSSessionUserIDKey` is another user. Without a screen the answer is empty and nothing breaks. The crash of R10 on macOS 15 came from another user inside somebody's session (`xpc_connection_set_target_uid`) | R10, review; the decision by a test |
| Weave.app is replaced while it runs | works as today; the W stays until Weave is started again | R8 |
| The menu bar starts after us | the W appears when the bar is there | R4 on macOS 15. On 26 the bar was started again under a running icon: it came back (R8) |

## The parts

One PR. Three new files for the icon, and a small one for the question about the screen, shared with the mouse.

| File | What | Lines |
|---|---|---|
| `crates/deskweave/src/mac_icon.rs` | the service's side: starts the program, the line, the end. Calls nothing of macOS, so its tests run on Linux, too | 220 |
| `crates/deskweave/src/mac_panel.rs` | the item, the picture, the menu, "seen or not" | 290 |
| `crates/deskweave/src/mac_session.rs` | who uses the screen; `why_not` in `kvm/macos_capture.rs` asks there, too | 45 |
| `crates/deskweave/src/bin/deskweave-icon.rs` | the program: only calls `mac_panel::run`. Empty on other systems, and in none of their packages | 15 |
| `icon_view.rs` | `State` and `Item` can be written as JSON. `MARK`: on a Mac nothing marks a shortcut, so `_` stays single | 10 |
| `features.rs`, `lib.rs`, `app.rs`, `daemon.rs`, `tray.rs`, `control/settings.rs` | the exceptions for macOS go. `mac_icon.rs` finds the program in `../Helpers/Weave Icon.app/Contents/MacOS/` or, while developing, beside the service | 20 |
| `crates/deskweave-ui/src/words.rs` | "Icon in the menu bar", "macOS does not show it right now", "It broke. Turn it off and on again." | 8 |
| `scripts/mac-app.sh`, `scripts/try-mac-image.sh`, `ci.yml`, `release.yml` | the fourth program, its folder, its `Info.plist`, a small `icon.icns` for the list of macOS 26; signed one by one from the inside to the outside, without `--deep`; the checks of the signature, the home folder and the oldest macOS for it, too; its ID in `fits` | 40 |
| `scripts/ci_plan.py` | the new files need `macos-intel`, `macos-tests` and `mac-image`, and no Linux or Windows | 4 |
| `docs/architecture.md`, `docs/features.md`, `CHANGELOG.md`, the help of `deskweave` | "None on macOS yet", "(Linux, Windows)" and "On a Mac there is neither yet" go. Section 5 gets no new exception for threads | 25 |

With a certificate of our own the inner bundle leaves the identity of the app and of the service as it was (review), and with it the permissions. `pkill -x 'deskweave-ui|deskweaved'` in the scripts needs no change: with the
service the icon goes.

## Limits

The limits of the service are not raised for it, and are now also **measured with the icon on**: 20 ms in 30 s, and 8192 KiB, which are 6144 KiB now.
Before, this row did not exist on a Mac.

| New row in `scripts/budget.sh`, only macOS | Limit | Measured |
|---|---|---|
| Size of `deskweave-icon` | 360,448 bytes | 348,960 |
| Own memory of the icon (footprint) at rest | 5632 KiB | 4312 (macOS 15) to 5084 (macOS 26) |
| All memory of the icon (RSS), as a backstop | 24,576 KiB (27,008 until 0.2.1) | 17,084 to 22,284 |
| Processor in 30 s at rest | 30 ms | 0 ms with `ps`; 0.2 to 17 ms in the tries |
| Icon turned off | no process `deskweave-icon` | none |

- After the menu was opened once, the icon keeps 2 to 3 MB more. A hundred openings add 1.1 to 1.4 MB, most of it in the first
  twenty (R11: 9.1 MB own and 28 MB in all on macOS 26), and a hundred new states nothing (R10). After a thousand it has 8.4 MB of its own on
  macOS 15 and 9.8 MB on 26: 0.5 to 1.1 KB for each opening, and that is macOS's own (review).
- These are the limits on Intel, where every pull request is measured. Set by the rule of plan 19: little more than what is measured, and one step more only with a reason.
- `MAX_BYTES` of the disk image stayed at 4,560,000 for each kind of processor. With the icon it had 4.09 million. (Now 4,020,000 and 3.86 million, since the app has nothing any more that reads pictures for Slint.)

**With Apple silicon** everything has limits of its own, so that those of Intel stay as low as they are. The full run checks them on macOS 26
(`macos-arm-tests`). Measured on 31 December in 18 rounds on three machines:

| With Apple silicon | Limit | Measured | Limit on Intel |
|---|---|---|---|
| Own memory of the service (footprint), at rest and with each part on | 2560 KiB | 2001 to 2321 | 6144 KiB, but of all its memory (RSS) |
| Own memory of the icon | 7680 KiB | 6737 to 6913 | 5632 KiB |
| All memory of the icon (RSS) | 45,056 KiB | 41,040 to 41,248 | 24,576 KiB |
| Own memory of the app, at twice the scale | 33,792 KiB | 26,866 to 30,914 | 17,408 KiB |
| Size of the service | 2,310,144 bytes | 2,287,248 | 2,658,304 bytes |
| Size of the icon | 376,832 bytes | 355,568 | 360,448 bytes |
| Size of the app | 5,029,888 bytes | 4,962,352 | 5,505,024 bytes |

- **Why more memory:** see R12 above. The app is likely to have old pictures of itself, too, which macOS keeps there (`docs/plan/06-window.md`, "Tried, not taken").
- **Why the service by its own memory:** all its memory together is about 10 MB there, and three quarters of that are parts of macOS that all programs share.
- **How much room:** about 10 % for memory, as on Intel. A program for Apple silicon grows in steps of 16 KiB, so each size has room for at
  least one step. Else a change of a few bytes, which passes on Intel, could make the full run red.

## Tests

| Test | Fails if somebody (planted mistake) |
|---|---|
| `mac_icon`, against made-up programs (shell scripts): sends the state at once and only changes; an ID that was not offered does nothing; a line that is too long or unreadable ends it | sends each time; trusts the ID; reads without a limit |
| `mac_icon`: a program that hears nothing, with a full line: ended after 1.5 s, and after "off" it is gone within 2 s | writes with `write_all` |
| `mac_icon`: a program that ends at once, and one that works before it ends: each is started twice, a third time only after a change, and `settings` says that it broke | starts it again each time because it had worked |
| `mac_panel`: the decision who may see the icon, from the user of the screen and our own | leaves a case out |
| The menu bar hides itself, from the start and later: `iconShown` does not become "no", and the first `shown` comes | takes a hidden bar for "not shown"; waits for a call of macOS (that one shows only on macOS 15) |
| `icon_view`: a name with `_` and `&` stands in the menu of a Mac as it is | doubles it |
| `features`, `watch`: the exceptions for macOS go, so the tests of Linux and Windows run on the Mac, too | leaves one gate |
| On a real Mac (`macos-tests`), with the real program: an item is there; `status` says that it is shown; its entries come from `icon_view`; off: no process; on: a process again; service killed: no process | forgets to kill, or to start again |
| The same, as people see it: a picture of the bar shows a W, another one when all is turned off, and the first one again. No Dock icon, and the keyboard stays where it was | draws nothing; never changes the picture; is an ordinary app |
| The program, started as another user in the session of the one at the screen, ends without a word | does not ask who is at the screen |
| The driving test runs a second time with the icon on, its menu open, and "Bring the pointer back" pressed through the accessibility interface | lets the icon take the pointer or the keys |
| `try-mac-image.sh`, with the finished image: the W is there, **then a double click opens the app**; the inner bundle has its own ID, a name that is not "Weave", `LSUIElement`, version and signature. The app is hidden, and "Open Weave" in the menu brings it to the front | only tells the app to come; puts the program beside the others (the mistake of R6), or calls it "Weave" (R7) |
| `budget.sh`: the rows above, and the service with the icon on | loads the part for menus into the service |

**No test puts a W into the menu bar of a real Mac by accident.** In the test mode of the service (`DESKWEAVE_TEST_MODE`) the icon starts only if the test names its program
(`DESKWEAVE_ICON_PROGRAM`), whatever the settings say. A release does not read that name: macOS counts what the service starts as Weave, with its permissions. The last but one test is the most important: the mistake of the first idea shows only in a finished `Weave.app`.

**Pull requests try it on macOS 26.** The full run before a release does so on macOS 15, too (`macos-15-icon`): some mistakes show only there.

**Apart from the PR**, on a real Mac. If a Mac forbids a step, that is written down here, never worked around:

- Update a signed 0.1.2 that may control this Mac: controlling still works without a new question.
- Open Weave the first time after a real download with a browser.
- Drag the new version over a running Weave.
- The menu bar that hides itself: the W comes and goes with it, and the settings say nothing.

**By hand, by the owner, with the app only** (one Mac and one other computer):

1. Open Weave. The W is in the menu bar. Look at it with a light, a dark and a coloured desktop picture, and in dark mode.
2. Click it, choose "Open Weave", then "Turn off for now" and "Turn on again".
3. Move the pointer to the other computer and back. The arrow under the W comes and goes.
4. Settings: turn the icon off, then on.
5. If the Mac has a notch: open an app with many menus. If the W goes, the settings of Weave say so.
6. "Quit" in the menu. The W is gone.
7. Log out and in, with "When you log in" turned on. The W comes by itself.

## Left out, and why

| | Why |
|---|---|
| Pop-ups on a Mac, such as who goes and comes back (18c) | needs Apple's permission for messages and a question to people. The new program has the ID that this needs, so it can come later there |
| A shortcut for the menu, pictures in the menu | nobody asked; macOS 27 hides pictures in menus anyway |
| Asking people to allow the icon, or explaining it in a pop-up | their choice. The settings of Weave say how it is |
| The icon without the service | Weave does not run then, and the W would say something wrong |

## Tried, and only read

Everything on GitHub's Macs, in branches of a fork that are deleted again, on 25 December 2026. The code of the tries is not in this repository.

| Run | What | Where |
|---|---|---|
| R1 51756525100 | a probe: memory, processor, looks, sizes of the picture, full bar | macOS 15.8 Intel and Apple silicon, 26.7 Intel |
| R2 51758006881 | the real service with (a), (b) in one file and (b) as an own program: rest, off, killed, hung, start, launchd, driving with an open menu | 15.8 and 26.7, Intel |
| R3 51757418718 | twice the scale, the list of macOS 26, full bar | the same |
| R4 51758093001 | long menus, dragged out, the bare loop, a bar that starts later | the same |
| R6 51760539792 | the whole app: double click, Finder, and the bundle of its own | 26.7 Intel |
| R7 51762320417, 51762347209 | the program in its own bundle, called "Weave" | 15.8 Intel and Apple silicon, 26.7 Intel |
| R8 51764340783 | **the way that is decided**, complete: "Weave Icon" | 15.8 Apple silicon, 26.7 Intel |
| R9 51765139327 | the driving test with the open menu, six times, and twice with the menu of another program | 15.8 Intel |
| R11 51777812410, 51779262518, 51781070618 | **what is built**, out of a finished image: looks, memory, full screen, a hidden bar, no room, not allowed; all Mac jobs of CI on both systems; planted mistakes | 15.8 and 26.7, Intel |
| R12 52811013476, 52872084636, 52909828287 | 30 and 31 December: what the icon's memory consists of, and the finished app with the new setting and without, in turns, one icon at a time | 15.8 and 26.7, Intel and Apple silicon |
| R10 51765321444 | each entry of the menu, a hundred openings, started as another user in somebody's session | 15.8 and 26.7, Intel |

**Not tried:** a real tinted bar (GitHub's Macs draw it opaque, whatever the desktop picture is), a notch, macOS 13, 14 and 27, two displays, VoiceOver, a real
login (`launchd` was only told to start it), macOS 26 on Apple silicon (no machine was free), and the certificate of the releases (the review took one of its own of the same kind).

**The driving test** failed once in R7. The try itself took too long for a picture of the screen, and after 2 s without an answer the pointer comes home, as it
should. With a shorter pause it passed six times of six (R9). It is in CI now.

**Read:** Apple, Human Interface Guidelines, [The menu bar](https://developer.apple.com/design/human-interface-guidelines/the-menu-bar) (a menu and not a
pop-over; people decide; do not rely on it; macOS hides what does not fit); [NSStatusItem](https://developer.apple.com/documentation/appkit/nsstatusitem),
[NSStatusBar](https://developer.apple.com/documentation/appkit/nsstatusbar) ("not guaranteed to be available at all times"); [Placing content in a
bundle](https://developer.apple.com/documentation/bundleresources/placing-content-in-a-bundle) (`Contents/Helpers`); Apple Support, [Change Menu Bar
settings](https://support.apple.com/guide/mac-help/mchlad96d366/mac). Only as search results, not read in full: Apple's forum, threads 788101 (no way to ask for "Allow in the
Menu Bar") and 836113 (`occlusionState` on macOS 27).
