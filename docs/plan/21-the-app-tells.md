# 21: The app tells how things are

## Goal

Weave knows a lot, and says most of it on the page of one device, where nobody looks when something is odd. The map, which everybody sees
first, had only a dot of 7 pixels for it. And with the app closed most things are told nowhere. This plan came out of a walk through the whole app
as a new user (26 December 2026). The look stays as it is (plan 06); what changes is where a sentence stands, and when it comes.

| Part | What a person sees after it |
|---|---|
| **21a** | The map says in a few words what is not as the green dot promises. The last page of connecting says that Weave goes on, and offers to start it at login. Place and "Forget" are on the page of the device |
| **21b** | Connecting leads to the first crossing on every system, asks on which side the other computer stands, and says before the desktop asks that it will |
| **21c** | After sleep, another network or a restart the computers find each other alone, within seconds. When a part does not, one line says which |
| **21d** | A word when files have arrived, and when some did not, also with the app closed |
| **21e** | The pointer does not go over by accident: first in the corners, later while a program fills the screen |
| **21f** | Small things |
| **21g** | A file that is on its way waits for a computer that is away for a while, and goes on |
| **21h** | Command+C copies on a PC, too, and Ctrl+C on a Mac |

The order follows what people complain about most with programs of this kind. At the top, by far: "it says connected, but the pointer does not go
over, and nothing says why", mostly because Scroll Lock was on. That is 21a. Each later part gets its details here before its code.

**In `main`:** 21a to 21e, 21g (as plan 22), and 21h to 21k, all of them in 0.3.0 or before. **Open:** the later step of 21e, and 21f, of which only parts are done.
**The pages of connecting** are new with plan 23, which is in no version yet. What 21a, 21b and 21h say about those pages is how they were up to 0.3.1.

## 21a: the map speaks

**One rule, in one place** (`note` in `state.rs`). Below the name of a device on the map, and in the shelf, stands one short line, the first of
these that is true:

| | The line |
|---|---|
| 1 | files are on their way: how long it takes (as before) |
| 2 | it has a problem (`Device::problem`, chosen in `answers.rs`) that lies **there**: its title, in at most about 20 letters |
| 3 | nothing of it is turned on: "Nothing is on". All that is on waits for the other side: "Waits for its yes" |
| 4 | in the shelf only: "Not here", "No place yet", "Connected" (as before) |

- **When all is well, nothing stands there.** The map stays calm. A device that is not here has its crossed-out sign, and no line.
- **What lies with this computer is said once, below this one** (`Problem::ours`, set in `answers.rs`): Scroll Lock, a question or a no of this desktop, a
  field for a password, a program over the whole screen or of an administrator in front here, a folder that is gone. Below each device it would look
  like as many faults elsewhere. Of several, one that asks for somebody wins.
- **While the pointer is away, the way back stands there,** "Go left to come back", whatever else this computer needs. Only Scroll Lock stands
  before it, as it is the reason why one cannot come back. What ends by itself, such as a locked screen, is never in accent.
- **While another computer controls this one,** its name stands below this computer before all else: "Used by MacBook". That is where the pointer is,
  and where a person looks who wonders who moves it. It is the most important line of the app, so it has the ink and the weight of a name, and the
  frame of this screen has the colour of the MacBook. The name comes last, so only a long name is cut. A frame says nothing else: what is open
  has a filled ground behind its name instead of a ring, or a screen would seem to have two frames.
- **A press on this computer** opens its page, and there the same thing stands first, with its sentence and its button: how to take it back, or "Try again".
- **The dot** is full only where something works. Connected, but nothing on, here or there: a ring in the same green.
- **The short words** are in `words::short`. It goes by the words of the service, not by their sentences, so a title can be changed without it.
  A test holds all of them against the narrowest place on the map: 380 wide, five computers.
- **Room:** each computer on the map now has the place for its line, also the lowest one. The screens are 3 % smaller for it in a window of 1060 by 640.
- **Accent** (dot and words) still means only: something has to be done about it here. "Your desktop asks" now belongs to it. Scroll Lock
  does not: whoever pressed it wanted it.

**On the last page of connecting,** in the half of this computer (up to 0.3.1; now one line at the bottom of the map asks once whether Weave shall start at login):

- "You can close this. Weave goes on." True everywhere, also where no icon can be shown.
- "Start by itself, when you log in": the row of the settings, with its switch. It is asked and never turned on in secret. It shows how it is, and
  it is not there where this Weave cannot do it.

**On the page of a device:**

- For a computer, the row "Stands" is the last one of the list. So it is there, too, when the map is not (small windows) and without a mouse.
- "Forget this device" is the last button, as it already was for a device that is not here. The page behind the pen has name and colour, as it says.

**Small ones:**

- "Nothing found yet" on Linux also names a firewall, and shows the address of this computer, which is what one has to type on the other.
- The page with the code shows the bar for the time that is left, as the page after the yes did.
- "Quit Weave" says that this computer cannot be reached then, as the menu of the icon does.

### Left out

- A button "Take it back": while another computer controls this one, "Turn off" does it (#168), one press away, and the menu of the icon has "Turn off for now".
- On Wayland the page of who controls this computer names "the edge that leads there". A computer without a place has none, and
  then the sentence should name only "Turn off".
- Lines for what is still turning on, and for a single choice that waits for the other side: they stand in its row, and the rest works.

## 21b: connecting, to its end

**The steps,** the same on every system (up to 0.3.1, see [plan 23](23-connect.md)): the code, "What should work between them?", **"Where does it stand?"**, "One moment" while the other side has
not said yes, "Try it", "That works". `connecting.rs` chooses the step, `pair()` in `state.rs` draws it.

- **The permission is asked for inside the steps.** Before "Turn on all three" one sentence says that the desktop asks, how often at most, that it may not
  name Weave, and what to press there; for macOS that a switch has to be turned on. That has to stand before: the dialog of the desktop lies over the
  app. It stands in the left half, which is this computer, on GNOME with a drawing of the switch and the button. Seen on real desktops: GNOME 46 and 51
  want a switch and then "Share", KDE Plasma 6.8 has "Allow", with a box for the next time. The names of buttons are said only in English, and a
  desktop that nobody has looked at gets the general words (`yes_on` in `words.rs`). While it asks, after a no, or when macOS has not
  allowed it yet, the left half says that instead of "Try it", in short lines that stay readable beside the dialog, with "Ask again" or "Try again", and "Later". After the yes it goes on by itself.
  Nobody is told to push the pointer while it cannot go over. The sentence before names no moment: the question for the edges comes only when both
  have said yes.
- **The place is asked for, never guessed.** A picture with this computer in the middle and four places round it; a taken one shows who stands there.
  Who says yes first is asked. The other one waits a moment for what was told, and goes on with the opposite place.
  If it is told of none, or there is an older version, it asks, too.
- **One answer is enough for both:** the packet `deskweave.kvm.place` in `docs/protocol.md` says who follows whom, and what stands on each side afterwards.
- **Both differ:** nothing moves. Both say so, in "Try it", on the map and on the page, and "Put it on the left" takes over what the other one said.
- **An older version there** hears nothing, so the step says that the place has to be set there, too.
- **Left in the middle:** while the app runs, a press on that computer on the map goes on where connecting was left. After "Later" or "Let me
  choose", or when the app was closed, a press opens its page. As long as nothing is on, or the mouse has no place, "Set it up" on that page
  leads back. So what is off on purpose never leads into the guide by itself.
- **The first crossing:** the page "That works" says the way back on every system, with the key of that system. It ends on both, whoever goes over
  first: where the other one has come to, the page says how to get this computer back.

**Presses from opening the app to the first crossing,** the other computer already open and found; both sides counted, without the dialogs of the system:

| | Before | Now |
|---|---|---|
| X11, sway, Windows | 5; the side was guessed, so on the wrong one 2 or 3 more on each computer | 6 |
| GNOME, KDE, Mac | 5, then the steps ended on the page of the device, and nothing said to push the pointer | 6 |

**Measured:** tests in `connecting.rs` go from the choices to "That works" with each word of the service (`portal_asks`, `portal_refused`, `no_permission`)
and a late yes. `tests/place.rs` has the marks with two services, `real.rs` two whole apps: one answer, and both sides fit.

**Left for later:** two computers with the same first moment both ask for the place; the second answer then either fits or both differ.

## 21c: back again, alone

What a person sees: open the lid, and the other computer is there before the hand is on the mouse. No key is stuck.

- After sleep, another network and a restart of either side, on each system and in each direction.
- A link that looks alive but is dead: how long the map stays green over it, and what the pointer does meanwhile.
- Keys that were held when a computer went to sleep are let go on both sides when it wakes.
- Does macOS slow the service down in the background when it was started by opening the app and not at login? Only the entry for the login says
  what kind of process it is (`ProcessType` in `login.rs`).
- The clipboard that stops without a word: a person notices it only by pasting something old. We would notice when a copy got no answer from the other
  side, or the desktop stopped telling us of copies; then the line on the map says "The clipboard is stuck". First find out whether it can happen.
- **Measured:** seconds until the first crossing works again, a table of system, direction and cause, before and after. By a script where that can be
  done in a container or on GitHub's machines, by hand where a real lid is needed.
- **Decided:** a missing computer is called when the network changes, when the app opens, when something is copied that is shared, and when a file is to
  go. Not when the pointer pushes at the edge: for that Weave would have to watch the pointer while nobody is there.
- **What remains:** a break somewhere in the middle of the network, that neither computer notices. If it lasts longer than about two minutes, they find
  each other within 2 minutes after it, and after half an hour within 10: only for this a missing computer hears from us on a clock.

## 21d: files say when they are there

- "3 files are in Downloads", with "Show in folder", by the pop-up that dragged files already have on Linux; on the map the line on top. The same for
  what did not arrive, and why, also for files sent from the menu of the file manager.
- **Measured:** for each way to send and each `why` there is exactly one word at the one who has to know, with the app open and closed.

**First step: Linux, outside the app** (`files_say.rs`).

- One message for each device and direction, for all that ended since the last one. A job of which one file failed is one: its rest is waited for.
  It waits until nothing moves any more and two seconds were quiet, so many small jobs after each other are one message.
- Who said five and sent two has not sent all: after 10 seconds, or when it is gone, the transfer has failed with `incomplete`, and says how many are here.
  If the others still come, they join it. A phone or an older Weave that never says how many there are can only be told about what came.
- "Sent" means that the bytes have left. Since plan 22 another Weave also confirms each file, and only then we say "arrived". No message outside the app claims
  that files arrived which nobody has confirmed.
- It shares one row with the messages about who comes and goes (18c): 10 seconds between two, and the files first, as they say why something is missing. A file in
  the middle fails only 30 seconds after its computer has gone, so "is not here any more" waits for it, at most a minute.
- The next message about files takes the place of the one before, but not of one that says what is missing: of those the last four stay, until the same
  job goes on. They are in the list of the desktop, as they are still true later.
- Of the messages in this row, one about files never follows another one while a computer waits for its turn: else a device that sends all the time would
  keep "is not here any more" away.
- Files that came: that they are here, or what is missing and why. Files that were sent: only if they did not get there.
- The app says with `front` whether it is in front. Then nothing comes up, and what ended meanwhile is not told later.
- A program that says itself how sending ends says so with `wait`: true. The menu of the file manager says false, and then a message also tells that
  something could not even begin.
- Files that are dragged over the edge keep their own message.
- "Show in folder" looks first whether the folder is there.

**Second step: the map**, on every system. Below the device that they came from, where the progress was: "3 files arrived", for ten seconds and without a
pop-up. Jobs that end within these seconds are added up, for each device on its own. Only what is all here counts; what failed is said by the line on top.
If the device needs somebody to do something, that stays there instead, and the files are on its page. In the narrow app a page covers the map, and then only
the page of the device itself shows them.

**Third step: Windows**, with the words and the row of the first step. A press on the message opens the app, where "Show" is; "Show in folder" is only on
Linux. A Mac gets nothing new outside the app: a message needs one more permission there. Its Dock jumps when a file has come, as before.

## 21e: no crossing by accident

**In the top corners a push has to last 0.4 seconds instead of 0.15.** The 60 pixels stay, and so does all the rest of the edge. It is no wall: who pushes on purpose goes over a
quarter of a second later, also at the very top.

- **Where:** the upper 80 pixels of the left and the right edge of each outer screen. There lies the button that closes a program: below the bar on GNOME (33 pixels, and
  47 for the title), at the very top on Windows (32), beside the tabs in a browser. If the other computer is above, the outer 80 pixels of the top edge
  of each outer screen. They are pixels as the desktop counts them. Where the scale is 200 % some count each pixel of the screen and do not tell the scale, so
  it is a fourteenth of the height of the screen, if that is more: 154 pixels on a screen with 2160.
- **Which place counts:** where the pointer would be now. GNOME and KDE tell only where it touched the edge, so what the hand moved along the edge since then is added. A slanted throw
  at the button often touches the edge further down.
- **Going home is never harder than today:** 60 pixels and 0.15 seconds, everywhere. The same goes for the hand that takes its own computer back at an edge.
- **As today:** files that are dragged over. On GNOME nothing goes over beside the top bar in about half of the cases
  (33 pixels, at both sides; at the left one because of "Hot Corner"): push a bit lower.
- **Why time and not distance** (calculated with the rule of `crossing.rs`): 144 smooth throws against the edge, and 45 ways of pushing on a touchpad, with strokes of 100 to 450
  pixels, 0.2 to 0.3 seconds long and 0.1 to 0.3 apart.

| A push needs | Throws that go over | The same, up to 0.6 s long (96) | Touchpad: slowest | Touchpad: over 1 s |
|---|---|---|---|---|
| 60 pixels, 0.15 s (before) | 66 | 29 | 0.17 s | 0 of 45 |
| 300 pixels, 0.15 s | 42 | 20 | 1.81 s | 8 |
| **60 pixels, 0.4 s** | **12** | **0** | **0.67 s** | **0** |
| 300 pixels, 0.5 s | 5 | 0 | 1.81 s | 12 |

  If the hand pushes 20 pixels more after the throw, 58 of the 144 go over, and 132 before. With shorter strokes than these, or longer pauses, a touchpad can need about 2 seconds.
- **The app:** no new switch and no new words.
- **Not known:** real hands, nobody has recorded any. The two numbers stand at one place in the code and are tried by hand before a release.
- **Measured:** 20 throws of 0.2 to 0.7 seconds at the button that closes a program, straight ones and slanted ones from the middle of the screen, and a click 20, 50 and 100 ms later.

| | GNOME 46, 51 | KDE 6.8 | sway 1.9 | KDE 5.27, X11 |
|---|---|---|---|---|
| Straight throws that go over, of 20 | 10, now 0 or 1 | 10, now 0 | 9 or 10, now 0 or 1 | 12, now 1 |
| Slanted ones | 10, now 3 | 9 or 10, now 1 | 9 or 10, now 1 | 11, now 1 |
| Straight and 20 pixels more | 14, now 1 or 2 | 19, now 2 | 16, now 2 | 20, now 3 |
| Slanted, the first click gets to the button | 0, now 17 (51) | 5, now 19 | 10 or 11, now 19 | not measured |
| A steady push in the corner | 0.2 s, now 0.42 to 0.44 | 0.2, now 0.43 to 0.45 | 0.2, now 0.42 to 0.44 | 0.2, now 0.41 to 0.43 |
| Touchpad, strokes of 200 pixels | 0.2 s, now 0.67 | 0.2, now 0.64 | 0.2, now 0.62 | 0.2, now 0.61 to 0.65 |
| Touchpad, strokes of 60 pixels in 0.12 s | 0.5 s, now 2.7 | 0.5, now 1.3 | 0.5, now 1.25 | 0.5, now 1.0 to 1.3 |

  Outside the corners nothing takes longer than before. After a straight throw that stays, each click closes the program (not measured on KDE 5.27 and X11). GNOME 46, 48 and 49 tell a program where the pointer is only when the mouse moves
  again: there a slanted throw and a click without one more pixel of motion misses, and lands where it landed before. Windows and the Mac were not measured. The rule is the same code there.

**A later step: while a program fills the screen,** the same longer push at its whole edge. Not on KDE: only a script of ours inside the desktop could tell there. GNOME tells it only for X11 programs. Weave asks
beside the push and never waits: without an answer in 50 ms it is as today. It asks for the screen at that edge, not for the active program. A program that keeps the pointer, as many games do, holds
it for good already (0 of 3 went over with GNOME 46, KDE and X11, 3 of 3 again afterwards).

## 21f: small things

Smallest first. **Measured** by the drawn tests, each with a situation of its own.

- While Weave is off, no phone says "Not here" beside computers that do not.
- "Files over the edge" is one choice too many while connecting. It stays on the page of the device.
- Until there are pop-ups on a Mac, the side that waits for a yes asks: "Is Weave open there?"
- "Not possible on this desktop" says which desktops work.
- The help says where new versions are, without asking anybody by itself.
- What an absent computer may do, and its name, can be changed before it is back.
- The text size of the system counts.

## 21g: a file waits for the computer

Moved to plan 22 (`22-files-arrive.md`).

## 21h: the same keys on a Mac and a PC

Command+C from a Mac arrives on a PC as the Super or Windows key, so nothing is copied. The switch for it counted for all computers, was off, and stood far
down in the settings of the computer that is typed on.

- **A switch for each computer**, `swap-control`, like the other ones: on its page, with `allow` and `deny`, and an administrator can lock it. It allows nothing: who
  turns it on does not let that computer type here by it.
- **Offered once,** on the last page of connecting, in the card with "Start by itself" (up to 0.3.1; the new pages do not offer it). It is off until somebody wants it, as the two keys change places,
  also in a terminal. Nothing pops up later.
- **Only between a Mac and another system.** Each tells the paired ones whether it is a Mac, with its colour, and nobody else. From an older version nobody knows it: the switch is
  there, the offer is not.
- **Whoever had the old switch on** has it on for each computer that is paired at the first start.

## 21i: the second day

- **The desktop did not allow it.** GNOME up to 50 asks after each start and each unlock, without a name. When the question was closed, only the open app said why the mouse stays. Now
  a pop-up does, at most once after each start, and a line in the menu of the icon for as long as it is so. Both ask again when pressed. Nothing comes while the desktop asks, while
  mouse and keyboard are off, or while no computer is here that the mouse could go to. The service decides that in one place, from the same answer of the desktop that the app shows.
- **GNOME shows the button only to who points at the pop-up,** so a click on its words does the same, and the words say so: "Click here to be asked again." Only where the desktop says
  that a pop-up can be pressed.
- **All pop-ups on Linux name the icon and the entry of the app.** Without them GNOME showed a grey sign, also with the package installed.
- **"Not here"** says that a computer connects by itself "when Weave runs there": it may be on without Weave. On a phone no Weave runs, so its sentence stays.
- **"Turn off for now"** lasts over a restart. The menu said that before.

## 21j: a name for a computer that is not here

- **The pen** stood only on the page of a connected computer, and not during a pause. The service never asked for that: name and colour are saved here, and nothing is sent. Now the pen
  is on the page of every paired device, except while the service itself does not run: nobody would save the name.

## 21k: where files from a device are saved

- **After a restart of Weave** the list "Received" is empty, as it is in memory only (07), and the page did not say any more where the files are. Now it has one row there: the
  name of the folder, "Files from it are saved here", and "Open".
- **Only while the list is empty,** as each file in it has its own way to the folder, and only for a device that may send files now. Not when they are off, locked by the
  administrator or during a pause.
- **The folder is the one that the service names:** if the chosen one is gone, that is Downloads. If the folder goes between the look and the press, the app says "It is not there any more."
  and the row names the folder that is taken instead.
- Nothing new is saved. Whether the list itself should last is a decision of its own, as it needs names of files on the disk.

## Tests

- **`state.rs`:** the rule, with each of its lines and which one wins; driven; the row
  "Stands" only for computers, and only where this one can control others.
- **`answers.rs`:** from the JSON of the service to the line on the map, for every problem that a device can have.
- **`words.rs`:** every short form is short, and every word in its list exists.
- **Drawn** (`tests/drawn.rs`): five computers, each with a line, in all sizes and with the names that hurt: nothing is cut, nothing lies on
  another, all of it can be read, light and dark. The two pictures of "it controls us" and "nothing is on" are no longer those of a calm map.
- At rest nothing is drawn.
