# 18c: Which computer went, and which is back

26 December 2026. Needs 06d (the icon on Linux) and 19 (the icon on Windows).

## Goal

A laptop went away and came back, and nothing told its owner: only the sign under the W changed. From now on the desktop says it in a short pop-up. It is
calm: who only lost the network for a moment, or uses a phone, hears nothing.

## What the person sees

"Mac" is the other computer, and "Tower" a third one. Nothing here is asked, and there is nothing to press.

| What happens | What the desktop says |
|---|---|
| The network has a gap of less than 15 seconds | nothing |
| Mac is shut down, restarted for long, or Weave is quit there | after 15 seconds "“Mac” is not here any more", and later "“Mac” is connected" |
| Mac falls asleep, its lid is closed, or its network is gone | the same. If it could not say goodbye, it takes about a minute more until Weave knows |
| Your pointer was on Mac when that happened | at once "Your pointer is back here from “Mac”. The connection was interrupted.", at most once a minute. Then only "“Mac” is connected" |
| Files from or to it still go on, or nobody has said yet how they ended | it waits for them, at most a minute: the message about the files says why something is missing (21d) |
| It comes and goes again and again | about each computer one message a minute, with what is true at that moment |
| Mac's lid is closed, and it wakes up for a moment many times a day | the first time that it is "connected", and then "not here any more". After that nothing, until it stays for 3 minutes |
| Mac restarts Weave after an update | nothing: that takes a few seconds |
| Weave restarts here | nothing. Who comes more than 15 seconds later is "connected" |
| Mac turns everything off for now | nothing, for it stays connected. The app shows what it does not allow |
| You turn everything off for now | nothing until it is on again, and nothing about what was meanwhile |
| You quit Weave here | nothing |
| You pair with it, or either side ends that | nothing: the app or the command is in front of you |
| Mac and Tower go or come at once, also because this computer slept or changed its network | one line: "“Mac” and “Tower” are not here any more". With more than two: "“Mac”, “Tower” and 2 more" |
| Mac goes, and Tower comes a few seconds later | the second message comes 10 seconds after the first one, so that both can be read |
| A phone or a tablet goes or comes | nothing: it does that all day |

## Decided

- **One pop-up for all computers,** not one for each. Each has the screen for 10 seconds, and what comes meanwhile is told together in the
  next one. Only the pointer waits for nobody.
- **What the user believes counts.** For each computer Weave remembers what it said last, and speaks only when that is not true any more. So who comes and
  goes all the time gets one message a minute, and none that is old.
- **Files have no time of their own.** They can go on after a short gap, and can fail before or after the message. So the next message says it when some failed.
  The app shows each of them. Files that were dragged have their own pop-up as well, at once.
- **Names are in quotes and only in the title.** A computer can be called "Tower and Mac", and some desktops read markup in the text below the title.
- **Normal urgency, not low.** GNOME puts what has low urgency only in its list, and shows no banner. The pop-up is "transient" instead: it goes by itself
  and does not stay in the list, because soon it is not true any more. On Windows it makes no sound.
- **No pop-up for a new pair.** Both people have the code in front of them at that moment.
- **Who comes late is told, too,** also when it was never here since Weave started: the computer that is turned on an hour after this one.
- **It comes with the icon,** over the connection that this has to the desktop. So it costs no second one, and works on GNOME without the extension for
  icons. Who turns the icon off gets none of it, as today with "wants to connect".
- **Windows has room for one pop-up.** So each stays for 10 seconds. A message about who went waits so long for one that asks to connect, and goes before the
  next one that asks: else a stranger who asks again and again could hold it back. What is not true any more by then is not shown.

## Feature switch

| | |
|---|---|
| Id | `arrivals`; for the whole computer, on from the start. The policy can lock it |
| Cargo feature | `icon`. A feature of its own is not worth it, see "Budget" |
| Needs | `icon` |
| Packets | none |
| Turned off | what it knows is forgotten, and nobody looks any more |
| In the app | a row below the icon's: "Say who goes and comes back" |
| At rest | nothing wakes up. There is a clock only while a message is due: at most a minute after a computer went or came |

## Budget

By itself it is about 10 KB of program. As much was saved elsewhere: two lists of network adapters were sorted by code that took 13 KB. So on
Windows the program is 1.5 KB smaller than before. At rest it uses no processor.
It remembers a few numbers for each paired computer.

## Mac

There are no pop-ups on a Mac yet, so the switch is not offered there. What it would take: the program of the icon (18b) asks macOS for the permission
to show notifications (`UNUserNotificationCenter`), which asks the user once; it needs a bundle with an identifier, which that program has not by itself, and
a signature. The daemon would send it title and text over the pipe that is there. Nothing of that is tried.

## Parts

- `arrivals.rs` decides, knows no desktop, and has all its tests in itself: one call with who is here now, and out come the texts and the next time to look.
- `kvm/`: the device from which the pointer came home because the connection broke, and how often that was.
- `files/`: whether files of a computer failed since some moment.
- `tray.rs` puts these together. `icon.rs` and `windows_icon.rs` show it.

## Done when

- Each row of the table that can be tried without a second real computer has a test, and a mistake planted in each rule is found.
- With real sleep and a real lid: tried by hand with the owner's laptop.
