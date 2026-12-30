# 07c: Dragging files over the edge

Revision 2, after a review. Folders are now a plan of their own, `07d-folders.md`, and are built first. Two tries came
before any code, see "Step 0". Both have answered: drags from a Mac and from GNOME are possible.
**Built:** all three parts, from a Mac and from GNOME 46, 48, 49 and 50.

## Goal

Take files or folders in the file manager, push them over the edge like the bare pointer, and let go: they are on
the other computer. It needs 07d, 04b, and for a Mac part 2 of 04c. Phones are not part of it.

**Our own code** (issues #59 and #60). They override the port rules in `AGENTS.md`: nothing here is ported. TwinDesk only
shows what the feature does, its edge cases and limits. Formats and rules come from the documents under "Sources".
Nothing new uses the lan-mouse libraries. No new dependency.

## What people see

| Step | The computer they come from | The computer they go to |
|---|---|---|
| Drag to the edge and push | the same push as without files | nothing |
| It crosses | the drag ends there, as with Escape. The files stay where they are | the pointer comes in. Linux, from part 3 on: "3 files from <name>. Let go to put them into Downloads" |
| Let go | "Sending 3 files" in the window | they arrive in the receive folder. Linux, from part 3 on: "3 files are in Downloads", with "Show in folder" |

It is always a copy, never a move, and it goes to the receive folder (`docs/architecture.md`, section 5), not into the
window under the pointer. Until the button is let go on the other side no name and no content is sent; from part 3 on the
other side learns how many files come.

| What happens | Result |
|---|---|
| The button is let go before it crossed | an ordinary drop at home. On a Mac, in the last 0.6 s before it crosses: nothing is sent, and the file almost always stays in its place. Let go within 5 ms after Escape it can still be an ordinary drop |
| Escape on the other side | nothing is sent, the pointer stays there. The other computer does not get the Escape |
| Back home with the button held: edge, keys, emergency keys, lost link | nothing is sent. The drag does not go on at home: start again |
| Scroll Lock while carrying | the pointer stays on that computer, as always. Letting go sends |
| Shift, Ctrl, Option, Alt, Cmd or Super is held | it does not cross. With them Escape means something else (Force Quit, the next window). GNOME does not tell us keys that were pressed before the edge: there, files with Ctrl or Shift held cross, always as a copy, and with Alt the drag does not end, so they stay |
| The other computer may not get files, or cannot take a folder | it does not cross. The drag goes on at home, and the window says why |
| `send` says no at the drop (a file is gone, 16 transfers wait, `files` was just denied) | nothing is sent, and the window says why |
| Lost link or full disk after the drop | the transfer fails with its reason, no half file is left (07) |
| A text, or what is no file yet (a picture out of a web page or a mail) | it does not cross |
| macOS asks whether Deskweave may read the Desktop | it asks at the first push, while the pointer is at home. The next push crosses |

## How it works everywhere

1. **Look only at the edge.** When a drag pushes at an edge, ask the system what is dragged. No watching, no timer.
2. **Three answers.** *Nothing is dragged*: as today. On a Mac that means: with the button held it stays at home. *These files*: go
   on. *Anything else*, a text, a list that is too long, no answer in time: it does not cross. A doubt never counts as
   "nothing". Each answer is good for one push. The next push asks again.
3. **Ask everything that can say no:** may this device get them, is it linked, can they be read, can the input be taken,
   is a modifier held.
4. **End the drag at home:** is the button still held? Escape. Wait until the drag **is seen to have ended**. Was the
   button held all the time? Only then the pointer crosses. If the end is not seen, it stays at home and nothing is sent.
   **Any press or release of the left button since the first question ends it:** nothing crosses, and the list is
   forgotten. To ask only "is it held now?" is not enough: let go and pressed again, that was a drop. GNOME cannot be asked
   for the button at all; what takes its place is under "GNOME".
5. **Carry** the list of paths. The other computer does not hear of the held button: it would click there, and a held
   button blocks the way back.
6. **On the release:** `Files::send`, once. It checks the paths again.

Steps 4 and 5 are the heart of it. A drag left waiting at home would drop its files with the next click, in whatever is
under the pointer, and a file manager would move them. Even after a crash of ours.

What is left: if the button is let go between the look at it and Escape, the program in front gets one Escape without a
drag. That is a gap of about a millisecond, and nothing crosses then.

**A drop needs a release of the left button without a press.** If a press comes first while carrying, the button was let
go somewhere between, and the list is forgotten. Other buttons go to the other computer as always.

**Who does what.** The new `kvm/carry.rs` is pure: nothing, asked, ending (1 s at most), carrying. Each question has a number;
an answer to an older drag is thrown away. `Crossing` says once that the push is complete. All that follows goes past
it, or its rest of 250 ms after `Cross` would hold the drag back. `kvm` does not import `files`: `daemon.rs` gives it two
functions, "may these go to this device?" (a new `Files::check`, which also opens the first file, because on a Mac
only that brings the question of the system) and "send them".

**Nothing of this may stop the daemon.** The questions about the drag and `Files::check` run outside its loop, one at a
time, 300 ms at most together (a first guess): opening a file can wait for the user's answer to macOS, and a pasteboard was seen that
did not answer for 12 s. A late answer is thrown away: no Escape, no crossing. While one still hangs, no other is asked.
The 300 ms are for steps 1 to 3 under "macOS". The looks for the sign also run outside the loop, but have their own limit of
1 s. For GNOME the 100 ms of part 2 count.

## macOS

Any program can read the drag pasteboard, and the event tap of 04c is there. A held button is known, so whatever is not
a file stays at home as today. Try A showed the rest on macOS 26.7.3, on GitHub's Intel Mac, with simulated input: 805 drags
from Finder and from a program of our own (runs 51319273153, 51322199027, 51325795503, 51330547561, 51336386022,
51341317641 and 51343552838 of `try/mac-drag`; A2, A3 and A4 also in 51339246616):

| Question | Seen |
|---|---|
| Without Escape (counter-check) | the file was moved or copied in 130 of 130 |
| A1: Who gets the Escape? | the program that has the keyboard. During a drag that is its source, even if another program is in front (menu bar). But a Finder window under the pointer can take the keyboard after a moment, and before the picture of the drag is there the program in front has it |
| Does it end the drag? | with the keyboard at the source: 180 of 180. With the keyboard at another program: 0 of 30, and the file was dropped |
| **Escape sent only to the owner of the picture** (`CGEventPostToPid`), without modifier flags | **161 of 161**, also with the keyboard elsewhere, and with Option or Cmd held |
| Escape with the flag of Option or Cmd | 0 of 49. The drag went on |
| A2: `changeCount` | changes with each file and each text, at the first motion. Not with a window, a frame in Finder, a click, or a click on a file (10 of each). Finder counts 3 for one drag, in up to two steps within 30 ms |
| A3: The held button | read as held right before and after Escape in all 785, and never wrong in between. A release is known after 0.2 ms, 3 ms at most (20) |
| A4: Reading the list | in 3 ms (once 14), 20 of 20, by a program started by itself, no question on the picture of the screen. Also with the stricter setting of macOS that is to come. With it the general pasteboard gave no answer within 12 s, but showed no question either, so here the answers count and not the pictures |
| A5: The sign of the end | **the window at `kCGDraggingWindow` level is gone.** It is there for files and texts, not for a dragged window. At the edge it went 0.60 s after Escape (0.56 to 0.70), as the picture first slides back. After a drop: 0.05 s |
| Is the sign true? | at the edge, then the pointer in the middle over a Finder window, then let go: with the sign the file stayed in 147 of 147. Escape without effect: no sign within 1 s in 63 of 63, and the file was moved |
| Let go 0 or 5 ms after an Escape to the owner | 6 of 40 were dropped all the same. So never cross on the Escape alone |

Run 51325795503 is left out of the counts for Escape. There most Escapes had no effect, 54 of 60 at the edge: Cmd and Tab of the
try had most likely left the flag of Cmd set, which was not logged. A later run logged it: 0 of 9 ended with the flag, 10 of 10
without it.

Three things for the code:
- **Twice the picture was gone for a moment, about 10 ms,** right after Escape and came back. So the sign counts only if several looks in a
  row, over 50 ms, find no picture. One look costs 1.3 ms.
- **The picture can be late:** 0.1 s after the press, but about 2.1 s in half of the drags on that Mac. So at the edge: a
  picture **and** a changed count mean a drag, ask for the list. Only one of the two: a doubt, it does not cross.
- **The count can change within 2 ms of the first motion.** The daemon may read it too late to see a difference, and then a drag
  looks like "nothing". So the count is read at the press, not at the first motion.

**The order:**
1. Is the button held, and is there a picture of a drag? **It is a drag of files only if all windows at that level have
   one owner, not us, and the count differs from the one at the press.** A tool for screenshots may have a window there, too, and
   the pasteboard may still hold the files of an older drag. The owner is the program that gets the Escape. The count from the
   press is valid only for that press: it is forgotten at the release and whenever a tap is opened or closed. Without one it
   is a doubt: no list is read, no Escape is sent, it does not cross.
2. The list, only the type for addresses of files and never a text, and all that can say no.
3. Owner and count once more: the same as in 1? Else no Escape is sent, and it does not cross.
4. Escape to that owner, without flags. We do not hold the pointer. If it leaves the edge before the sign, it stays at home and
   nothing is sent.
5. Wait for the sign, 1 s at most. Was the button held all the time? Only then it crosses. Else it stays at home and nothing is sent.
6. While the capture starts, no release is reported. So compare the number of presses and releases (part 1) and
   ask for the button once more after `start()`. If they differ, the button is up, or
   `start()` or the link fails, go home and forget the list.

**The other way, not needed now:** a nearly transparent window of our own at the edge takes the drop. It worked in 50 of 50, and
the drag was over 0.17 s after showing it (0.12 to 0.42) instead of 0.60 s. But it needs a helper with AppKit, and we must post a
release that the hand did not make, so the button then reads as up. Only if the 0.6 s feel too long by hand.

**Still open, for a try by hand:** a real mouse and a trackpad, also dragging with three fingers; how long the picture takes on a real
Mac, at the start and when it slides back; whether the 0.6 s at the edge feel right; Desktop, Documents and Downloads, where macOS
may ask for the files themselves; the installed daemon instead of a program of the try; browsers and Photos; two screens.

## GNOME

The portal tells that the pointer is at the edge, then motion, keys and buttons, but nothing about a drag. Try B showed the
rest on GNOME Shell 46.0 with Mutter 46.2 (runs 51272557973, 51273939213 and 51274968710 of `try/gnome-drag`):

| Question | Seen |
|---|---|
| Does the edge count during a drag? | yes, for a file, a text and a window. The release comes to the capture then |
| Can the files be read? | yes, as `XdndSelection`, by an X11 window that is never shown, in about 1 ms, also while we capture. A text answers without `text/uri-list` |
| And without a drag? | Mutter refuses, also after a drop and during the drag of a window |
| Does Escape end the drag? | yes: the program is told, nothing is dropped, and Mutter refuses the list about 3 ms later. While we capture, Escape comes to us instead |
| With a key held? | with Alt it does not end the drag but opens the switcher of windows. Ctrl and Shift do no harm |
| Drags of a program under XWayland (GTK 4)? | it owns the selection itself, and Escape did not end its drag in 5 of 5. 1 s after a drop or a cancelled drag nobody owned it |

**The three answers here.** Mutter is known by its window: same X client as `_NET_SUPPORTING_WM_CHECK`. If **Mutter** owns the
selection, `TARGETS` is asked: refused is "nothing", `text/uri-list` is "files", all else is "anything else". If a program
owns it, its files do not cross: we could not end that drag. No owner is "nothing". A window that is dragged looks like
"nothing" too; that is for the repair below.

**The order.** Giving back goes over D-Bus, Escape over another socket, and the hand still pushes, so the edge can capture
again before Escape is there. Measured with motion every 2 ms:

| Order | The drag ended |
|---|---|
| Give back 1 pixel inside, as today, then Escape | 17 of 40. In the others the Escape came to us |
| The same, with a step of 100 pixels inwards on the socket of the Escape | 32 of 40 |
| The same, up to three times | 40 of 40, but mostly only after 100 ms, up to 206 |
| `Disable` the capture, Escape, `Enable` it | 30 of 30, but the capture then gets no motion and no buttons any more |
| **Give back 200 pixels inside, then Escape** | **60 of 60**, 20 of them with 30 pixels every 2 ms. The next crossing and the release worked each time |
| No Escape (counter-check) | 0 of 10, and the file was dropped at home |

So the order is:
1. Is a key held, as far as we know? Then it does not cross. Is the owner Mutter, and are there files? May they go there?
   All answers together have 300 ms, as on a Mac. A disk may sleep, or never answer: then the files stay at home, and a pop-up says so once
   for each push (`drag_slow`). Until that disk answers, one job waits for each of its folders that was tried, and files of other folders
   can cross. An answer counts only for the push that asked. When that
   push has ended in any way (rest, pulled back, the button, the settings, another push), it is thrown away, or it would end the next drag and
   send the files of the first.
2. `Release` with a `cursor_position` 200 pixels inside the edge.
3. Wait until **GNOME itself** says that it has stopped sending the input to us (`DeviceStopEmulating`), 1 s at most. The
   portal answers `Release` before GNOME has done it. With Escape right after that answer, 12 of 16 drags did not cross
   or needed several attempts, because the Escape came to us (runs 51460848672 and 51458999024).
4. Escape. Then ask for the list until Mutter refuses it, 100 ms at most (it took up to 24). **Not refused, or our capture saw the Escape:
   the pointer stays at home and nothing is sent.**
5. Refused: put the pointer back outward by 196 pixels, with what sent the Escape. So it lies just before the edge again, where
   the hand is, and the jump is hardly seen. The last 4 pixels are for the hand: if it stops, nothing crosses.
6. Cross with the next motion that reaches the edge, **within 500 ms after the refusal, and only if Mutter refuses again
   there**. Else the list is forgotten: Mutter refuses after an ordinary drop, too, and the old list would cross with whatever is
   dragged next.

Never `Disable` and `Enable`. The library always gives back 1 pixel inside, so this needed our own capture (04e has it).

**A held button without files.** 04b has repaired most of it: a file, a text and drags of X11 programs stay at home. A window,
marked text and a scroll bar of a Wayland program still crossed with the button held, and the pointer came home when it was let go. Part 1
of `04e-own-capture.md` has repaired that, and part 2 of it gives this plan the 200 pixels.

**Still open, for a try by hand:** a real mouse and a touchpad, as the input was simulated; how the jump of 200 pixels looks; the button let go
in the 3 ms before Escape; newer versions of GNOME; programs with Qt, and browsers.

**Accepted:**
- If the button is let go between "home has it" and Escape, that is an ordinary drop at home, 200 pixels inside the edge, and the Escape
  then goes to the program that has the keyboard.
- Any program under XWayland can say that it is Mutter, and give a list. The files then go to a
  device of the same person that may get files, and only while that person pushes against the edge with the button held, and lets go there. Most programs
  could read these files anyway. One in a sandbox could name files that it cannot read, but it does not get them.

Escape goes out through what injects input when this computer is controlled. So a drag crosses only **if some device may
also control this computer** (`kvm-receive`). Else the window says so (`drag_needs_control`); we do not ask for it.

## Other systems

**To** any computer it works from part 1 on: for the receiver these are ordinary files. **From** KDE and sway: not built. Our own
capture is there since 04g. **From** Windows: 19j, open. **From** X11: later, when somebody asks.

## Step 0: two tries, before any code

On branches that are not merged. Both are done, and the answers are in this plan. Now it is reviewed again.

**A. GitHub's Mac** with simulated input (branch `try/mac-drag`): **done**, the answers are under "macOS". Once by hand on the
owner's Mac is left for the test of part 1, from the window.

**B. GNOME Shell 46 without a screen** on GitHub's Ubuntu (branch `try/gnome-drag`): **done**, the answers are under "GNOME".

| Answer | What follows |
|---|---|
| A1: Escape goes to the program with the keyboard | we send it to the owner of the picture, without flags. The source need not be in front |
| A5: there is a sign | no window of our own, and no PR more before part 1 |
| A2: yes, but the count changes too soon | the count is read at the press of the button |
| A4: no question | the list is still read only when the push is complete |
| B: one order is sound, and the list can be read | part 2 stays, with our own capture (#59) |
| B: a held window, text or file crosses and hangs | the repair in plain `kvm` first |

## The parts

Each is one PR and usable by itself. The numbers are changed lines without tests, estimated.

**Part 1: from a Mac (built, about 1 000 lines without tests; 450 were planned).**
- `kvm/carry.rs` (new), `kvm/mod.rs`, `kvm/sending.rs`: as above. `files/send.rs`: `Files::check`. `daemon.rs`, `features.rs`,
  `Cargo.toml` (`drag`, and the pasteboard feature of `objc2-app-kit`, which is there).
- `kvm/capture.rs`, `kvm/macos_capture.rs`: "a drag pushes", "end it", "it has ended". `why_not` is asked before Escape.
- `kvm/mac_core.rs`: while a neighbour takes files, the tap at home also gets press, release and motion with the left button, only
  to look. Today it gets only motion without a button, so it would not see a drag push. Still no key is seen at home, and
  what was clicked is not known. The thread of the tap reads `changeCount` at the press, outside the lock of `Core` and without
  waking the daemon. If that fails, this drag does not cross. The tap also counts presses and releases of the left button, in every
  state, also while the capture starts. `carry.rs` notes that number at the first question and compares it before Escape, at
  the sign and after `start()`. If it differs, the list is forgotten. No picture at the edge: it stays at home, as today with a held button. If the count
  has changed, the next push asks again.
- `kvm/mac_drag.rs` (new): the count, the file URLs (Finder's `/.file/id=` form becomes a path), Escape without modifier
  flags and with our mark, only to the owner of the picture; the button; the sign of A5, which must hold for 50 ms.
- 50 ms, 300 ms, 1 s and the wait for a late picture come from simulated input. They are constants in one place, and each try logs its
  times, without names. The test by hand sets them before the switch is offered.
- Why a drag did not cross, or was refused at the drop: in `lastEnd`, which the window shows already. New words in
  `words.rs`, the test list in `answers.rs` and `06-window.md`: `too_many`, `drag_keys`, `drag_cross_key`,
  `drag_no_end`, `drag_slow`, `drag_no_file`, `drag_off`, and from part 2 on `drag_needs_control`. The
  others are there (`is_folder`, `cannot_read`, `peer_refused`). The switch in the window.

**Part 2: from GNOME (about 350).** With it comes a pop-up here with the reason when a drag did not cross. It needs our own capture (#59). `kvm/x_drag.rs` (new) asks for `XdndSelection` with `x11rb`, outside the
loop of the daemon: it goes on while the answer is on its way. At most 4 MiB, 100 ms, only `file:` addresses of this
computer. It connects for the push only, and only if XWayland runs already: starting it would cost
about 95 MB until the user logs out. Without it nothing can be read, so nothing crosses with files.
**A question must never outlive its window:** GNOME Shell before 49.3 crashes when it refuses a question of a window that is
gone, and here a refusal is what we wait for. So the connection and its window stay until the last question is answered, also when the
push ends, the feature is turned off or the daemon stops; for a killed daemon `SetCloseDownMode(RETAIN_TEMPORARY)`, as in
`wayland_held.rs` and `clipboard/x11.rs`, and at most 8 questions at a time. Use what is there, do not write it a third time.
`kvm/sending.rs`: the first report of a push asks for `TARGETS` only; `text/uri-list` is read when the push is complete. Then the order under "GNOME". Escape is an `InjectOp` of ours. One new word, `drag_needs_control`.

Built, about 740 lines without tests and comments, and 37 KiB more in `deskweaved` instead of 25. The offer, the checks, carrying, the drop and `lastEnd` are those of the Mac. What is its own:
- `kvm/x_drag.rs` has the paths of the list and the steps of the end, `kvm/wayland_capture.rs` takes these steps, because only the capture
  sees the edge and the button, and `kvm/wayland_held.rs` reads the list, also in parts (`INCR`).
- `kvm/edge_portal.rs` says when home has the input again.
- `files-drag` is built on Linux with `kvm-portal`. Without it, or on another desktop, files stay at home as before.
- After the drag has ended the pointer must get to the edge within 500 ms. A hand that stops there gets the pop-up: the files stayed here.
  The pointer is put back to just before the edge, and that was enough for a slow hand, so the time did not become longer: a
  wrong list has less time to cross. Without it, 0 of 20 crossed with 125 and 250 pixels per second.
- Not on GNOME 47: our own capture is not used there (04e).
- The switch in the window is there on every Linux desktop, and its text says "only on GNOME": the window does not know what the
  capture of this desktop can do.
- For later: files from the icons on the desktop (the extension of Ubuntu) stayed at home in 3 of 94 drags, on 46 and on 50. One of
  the three was looked at: the extension gave an empty list, also to another program, until the end of that drag. Why is not known. They get
  the pop-up and can drag again.

**The proof, on GNOME Shell 46.0 and 50.1 without a screen** (runs 51489681636 on 46 and 51484952734 on 50, of `try/gnome-drag`, simulated input, with the question of
the portal answered). The numbers are for each of the two:

| What | Crossed | Files there |
|---|---|---|
| A file, 1000 files, a file with a fast hand, 20 each | 60 of 60, each at the first attempt | 60 |
| A file, the last part with 125, 250, 400, 600 and 1000 pixels per second, 20 each | 100 of 100, each at the first attempt | 100 |
| A text, a window, 20 each | 0 | none |
| A file whose program hangs, 20 | 0. It stays an ordinary drag | none |
| The button let go right after the jump, and the hand stops, 20 | the pointer without the files, 2 on 46 and 0 on 50 | none |
| The same, and the hand goes on, 20 | the pointer without the files, 1 on 46 and 0 on 50 | none |
| Nothing dragged, 20 | 20, after 191 ms, as before | |
| Nothing dragged, right after a drag that did not cross, 40 | 40, after 192 ms | none |

In all of them no original was moved or gone, nothing was dropped at home, and the next click at home was an ordinary one. No Escape came to
us. With 125 pixels per second a file crossed 0.03 s later than the bare pointer.

**The Files app itself** (Nautilus 46.4 on GNOME 46.0, and 50.2.2 on 50.1, run 51483252232): one icon, three that were selected, and then another
one, 10 times each. 60 of 60 crossed at the first attempt and arrived whole. The originals were as before, nothing was moved or renamed, no
window opened, and the window looked the same afterwards.

**Part 3: the other computer says what happens (built, before part 2, about 700 lines without tests; 200 were planned).** Linux: one pop-up
when files come in; the same one changes when
they have arrived, or says why not. "Show in folder" asks `org.freedesktop.FileManager1`. It needs `icon`, which has the code
for pop-ups. A Mac shows it only in the app;
Finder does not come up by itself, it could take the keys that somebody is typing.
- `kvm/news.rs` (new) notes the newest drag, `dropped.rs` (new) makes the text out of that and of the list of `files`, and
  `icon.rs` shows it. A change after the start goes at once, another drag only after 10 s.
- For the first second after the button is let go the text stays, so that small files change it once and not twice: GNOME shows
  each change like something new. After that: "On the way to Downloads".
- **Only the newest drag is told.** If somebody drags again while a large file is still on its way, its end is only in the window.
- When one file of several fails, the others go on in a transfer of their own. So the text says only "Not all of the 3 files arrived".
- **What begins later than 10 s is not told.** The time does not run while the same computer still sends something else.
- For later: a device that may control this computer, but not send files, can take the pop-up away from the drag of another one.
- A folder counts as a file until it has arrived: the sender knows only paths, and says only how many.
- Moved to part 2: as the sender, a pop-up with the reason when a drag did not cross. Before that nobody could see it.

**Changed with #124,** because somebody dragged three times and saw nothing. Tried on a real GNOME Shell 46:

- GNOME keeps at most three pop-ups waiting. One that comes when they are three goes only into its list, and *later changes of that
  one never come on the screen either*. We used one pop-up for all drags, so all later ones were silent, too. Now each drag has its own.
- While a program fills the screen, only urgent ones are shown. What the user holds is urgent now, and also the first word if the drag is
  over by then. The next one is ordinary, else it would stay until it is closed. It is said twice: GNOME without animations reads how
  urgent a change is only after it has decided how long it stays.
- Another drag waits 1 s, not 10. The last eight are known, and each has its own transfer. "On the way" comes after 0.3 s, with how far it
  is, once a second for ten seconds: longer than that, GNOME would keep it on the screen.
- A notification service that does not answer within 3 s is asked for a new pop-up. When the old one comes after all, it is closed.
- The hint `resident` with our app in front was a suspicion, too. It is not the cause: for GNOME these pop-ups belong to no app.
- On Linux the sender is told as well. On a Mac the folder jumps in the Dock (`files/macos.rs`).

## On the wire

A drop is a normal `kdeconnect.share.request`, or `deskweave.files.folder` of 07d. Part 3 adds one optional field, which others
ignore: `files` in `deskweave.kvm.enter`, how many come along, 1 to 10 000. What this device begins to
send within 10 s after the button was let go counts as the drop. While it still sends something else, that time does not run.

That was not enough: after Escape the pointer stays there, and nobody would have told that computer that nothing comes any more. So the
sender says it with the same field in a `deskweave.kvm.ping`: 0 for "none will come", else how many were let go now.

## Limits

- Who gets a drag can end it with `return`, and then nothing is sent. It cannot ask for a file, and until the drop it
  learns only how many come.
- 10 000 paths, 4 MiB, as in 07. A folder counts as one; its limits are in 07d. `Files::check` never looks into a folder.
- Pop-ups: one for each drag, at most one each second. About ten in a row may be urgent, then one each ten seconds; the others come as
  ordinary ones. Logs never have a name.

## Switch

| Id | Cargo feature | Section | Default | Needs | Word |
|---|---|---|---|---|---|
| `files-drag` | `drag` = `files` + `kvm` | `files` | off | `files-send` | `drag`, not for phones: "send it files by dragging them over the edge" |

- **A word of its own.** `files` stays what it was, so nobody gets more than he allowed. `drag` brings `files-send` along, as its
  text says, and **never** the control of the mouse: `kvm-send` is not in "needs". Without it no pointer crosses, so no
  drag either. The answer of `allow <device> drag` says that `control` is missing, and the window shows the same.
- So the rule "what a feature needs is in the same section" stays, and its test, too.
- Devices with `files` and `control` do not get it by themselves. The window offers it once.
- The administrator can lock it. Off: the tap at home sees no button, as today, and there is no X11 connection.
- Documents: `docs/protocol.md`, `docs/architecture.md` (the tap sees the left button and motion with it, the X11 connection), `docs/features.md`, wiki.

## Budgets

- At rest: no thread, timer or wake-up more. On a Mac the thread of the tap wakes also for the left button, as it does for each motion today, and reads the
  count at the press. The daemon is not woken. Elsewhere nothing.
- GNOME: a push without files costs one question, and the bare pointer crosses no later: the push takes longer.
- Looking for the end of a drag: only after Escape, for 1 s at most.
- At most 2 MiB for 10 000 paths, given back at the drop. `deskweaved`: at most 25 KiB more for each part.

## Tests

| Part | By automation |
|---|---|
| 1, pure | Every row of the table of obstacles. A press before the release sends nothing; one drop sends once; the release of another button is no drop. The held button and Escape never reach the other side. An answer that comes after the drag. The button let go before, during and after Escape. No sign of the end. A picture that is gone for 10 ms and comes back. A changed count without a picture. Let go and pressed again before the sign. A foreign window at the level of the picture with an old list. A drag that began before the link, with an older count from a press. Another owner just before Escape. The pointer leaves the edge during the wait. A pasteboard that hangs: the daemon goes on. The link lost between Escape and the sign. The button let go while the capture starts. Each modifier. Emergency keys, Scroll Lock and a lost link while carrying. A second drop while 16 transfers wait. The 250 ms after `Cross` |
| 1, switch | `allow files` grants neither `files-drag` nor `kvm-send`; `allow drag` grants no `kvm-send`, and nothing to a phone |
| 1, GitHub's Mac | The Swift program drags a file and a folder to a test peer: the bytes arrive, the original stays, its drag ended without a drop, no other program got the Escape. Coming home, and `kill -9` while carrying: nothing is moved |
| 1, what runs where | In CI: what the real pasteboard, button and tap say of a drag, and one file from Finder to a test peer. Tried only by hand on a branch, before the review: 10 files and 5 folders in a row, letting go early, coming home with the button held, a window at the edge, `kill -9` |
| 2, pure | The order, Escape that comes back to us, an ordinary drop just before the refusal and then a dragged window, no answer, a list over 4 MiB |
| 2, real | GNOME Shell without a screen: 1 file, 10 000 files, a text, a window, no drag, an old selection of an X11 program (a bare push crosses, no Escape is sent), a slow source. The dialog of the portal cannot be answered there, so the whole way is tried by hand |
| 3 | A fake notification service: the texts, one pop-up only, nothing from a device that does not drive us or may not send files, 100 drops in a second. The pop-up goes with Escape, leaving, a stopped transfer, a lost link and a silent sender. A slow desktop and a slow disk. A file manager of the test gets the files |

**By hand, from the window, no commands.** Part 1: one file, 50 pictures, a folder and a 5 GB video from the Mac to Linux; let
go at home; Escape; back home with the button held; no network while carrying; `files` denied on the other side. Each
time: is every original where it was? Part 2: the same from Linux to the Mac, and a window and a text against the edge.
Part 3: is it clear where the files went?

## Left out, and why

- **Into the folder or window under the pointer.** The other computer would have to start a real drag, and it breaks the
  rule of the receive folder. "Show in folder" gives real files to drag on from. Decide again after using part 3.
- **Dragging out of the computer that is controlled,** back over the edge. It needs a packet of its own. Until then use
  the mouse of that computer, or its "Send files".
- **Promised files** (Photos, mail), moving, a picture of the file at the pointer, and going on with the drag at home after
  coming back.

## Sources

- Apple: [drag pasteboard](https://developer.apple.com/documentation/appkit/nspasteboard/name-swift.struct/drag),
  [window levels](https://developer.apple.com/documentation/coregraphics/cgwindowlevelkey), [alert](https://mjtsai.com/blog/2025/05/12/pasteboard-privacy-preview-in-macos-15-4/) (quoted)
- [InputCapture portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.InputCapture.html).
  It does not say what happens to a drag, so the source decides, read only for the behaviour. Mutter 46.2:
  [capture](https://gitlab.gnome.org/GNOME/mutter/-/blob/46.2/src/backends/meta-input-capture-session.c), [events](https://gitlab.gnome.org/GNOME/mutter/-/blob/46.2/src/core/display.c), [drag](https://gitlab.gnome.org/GNOME/mutter/-/blob/46.2/src/wayland/meta-wayland-data-device.c), [selection](https://gitlab.gnome.org/GNOME/mutter/-/blob/46.2/src/x11/meta-x11-selection.c)
- [XDND](https://www.freedesktop.org/wiki/Specifications/XDND/), [ICCCM](https://www.x.org/releases/current/doc/xorg-docs/icccm/icccm.html), [EWMH](https://specifications.freedesktop.org/wm-spec/latest/), [FileManager1](https://www.freedesktop.org/wiki/Specifications/file-manager-interface/)
