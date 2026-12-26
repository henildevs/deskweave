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
| Mac is shut down, restarted for long, or Weave is quit there | after 15 seconds "Mac is not here any more", and later "Mac is connected" |
| Mac falls asleep, its lid is closed, or its network is gone | the same. If it could not say goodbye, it takes about a minute more until Weave knows |
| Your pointer was on Mac when that happened | at once "Your pointer is back here. The connection to Mac was interrupted." Then only "Mac is connected" |
| Files were on their way from or to it | at once "Mac is not here any more. Files were on their way." If they were dragged, their own pop-up says what became of them |
| Mac restarts Weave after an update | nothing: that takes a few seconds |
| Weave restarts here | nothing. Who comes more than 15 seconds later is "connected" |
| Mac turns everything off for now | nothing, for it stays connected. The app shows what it does not allow |
| You turn everything off for now | nothing until it is on again, and nothing about what was meanwhile |
| You quit Weave here | nothing |
| You pair with it, or either side ends that | nothing: the app or the command is in front of you |
| Mac and Tower go or come at once, also because this computer slept or changed its network | one line: "Mac and Tower are not here any more". With more than three: "Mac, Tower and 2 more" |
| Mac goes, and Tower comes a few seconds later | one pop-up with both lines |
| A phone or a tablet goes or comes | nothing: it does that all day |

## Decided

- **One pop-up for all computers,** not one for each. It has all news of the last 10 seconds, so a second one never hides the first, and a network that
  changes does not fill the screen.
- **Normal urgency, not low.** GNOME puts what has low urgency only in its list, and shows no banner. The pop-up is "transient" instead: it goes by itself
  and does not stay in the list, because soon it is not true any more. On Windows it makes no sound.
- **No pop-up for a new pair.** Both people have the code in front of them at that moment.
- **Who comes late is told, too,** also when it was never here since Weave started: the computer that is turned on an hour after this one.
- **It comes with the icon,** over the connection that this has to the desktop. So it costs no second one, and works on GNOME without the extension for
  icons. Who turns the icon off gets none of it, as today with "wants to connect".
- **Who wants to connect goes first.** Windows has room for one pop-up, and that one waits for an answer.

## Feature switch

| | |
|---|---|
| Id | `arrivals`; for the whole computer, on from the start. The policy can lock it |
| Cargo feature | `icon`. A feature of its own is not worth it, see "Budget" |
| Needs | `icon` |
| Packets | none |
| Turned off | what it knows is forgotten, and nobody looks any more |
| In the app | a row below the icon's: "Say who goes and comes back" |
| At rest | nothing wakes up. There is a clock only in the first 15 seconds after a computer went |

## Budget

The program grows by 15 KB, of 5.4 MB (Linux). That is more than "a few KB", but 0.3 %, and all of it hangs on the icon. At rest it uses no processor.
It remembers the name and a few numbers for each paired computer.

## Mac

There are no pop-ups on a Mac yet, so the switch is not offered there. What it would take: the program of the icon (18b) asks macOS for the permission
to show notifications (`UNUserNotificationCenter`), which asks the user once; it needs a bundle with an identifier, which that program has not by itself, and
a signature. The daemon would send it title and text over the pipe that is there. Nothing of that is tried.

## Parts

- `arrivals.rs` decides, knows no desktop, and has all its tests in itself: one call with who is here now, and out come the texts and the next time to look.
- `kvm/`: the device from which the pointer came home because the connection broke, and how often that was.
- `files/`: which transfers go on or broke off.
- `tray.rs` puts these together. `icon.rs` and `windows_icon.rs` show it.

## Done when

- Each row of the table that can be tried without a second real computer has a test, and a mistake planted in each rule is found.
- With real sleep and a real lid: tried by hand with the owner's laptop.
