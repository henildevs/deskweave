# 22: Files arrive, and Weave says so

Two things: "Arrived" is said only when the other computer has the file, and files go on by themselves after a break. All four parts are built (0.3.0).

## Where we were

- "Sent" meant that the last byte has left. Only for a whole folder (07d) the receiver said that it is saved: it closes its side of the TLS
  connection properly, after the folder has its final name.
- A connection that is silent for 30 s ends, and so did the transfer. After a gap of 10 s files went on; after one of 40 or 90 s, 0 of 40 arrived.
- 21c brings the link back within seconds. 21d says what came and what did not. This plan builds on both and changes neither.
- 21g ("a file waits for the computer") is taken over here as 22c and 22d, but only between two Weaves. Its part in `21-the-app-tells.md` only points here.

## Decisions

| Topic | Decision | Why |
|---|---|---|
| How the receiver confirms | As for a folder: a proper TLS close after the file has its final name | It is there and tested. No new packet, no second way |
| How each side knows that the other can | A new name in the capability lists, `deskweave.files.saved` | A close alone proves nothing: a phone may close properly, too, whatever became of the file |
| After a break | The file that was cut begins again from its first byte. Those that arrived are not sent again | See "Begin again, or go on in the middle" |
| Who decides whether it goes on | The receiver has the last word | Somebody can stop it there while the connection is gone, and the sender does not hear of that |
| Phones and older versions | After a break the transfer ends, as today | They cannot say whether somebody stopped it. So in doubt it was a stop |
| Restart of the sender | Nothing waits any more | A file that goes out by itself days later surprises. And nothing about files is written to the disk |
| Switch | None of its own. It is part of `files`, `files-send` and `files-receive`, with their lock for administrators | It adds no right |

## The packets

**`deskweave.files.saved`** stands in the lists like the name of a packet, but no such packet is ever sent. Incoming: "I close properly when your file is saved."
Outgoing: "I wait for that." It is there only for a device that may use `files-receive` or `files-send`, as for all types.

Only if the other side lists it:

- The sender ends a file as it ends a folder: TLS `close_notify`, but not the end of the TCP connection. Then it waits for the proper close.
- The receiver sends its "still busy" byte while it writes, as for a folder, and closes properly once the file has its final name. Any other end means: not saved.
- **An empty file** gets a port, too, with `payloadSize` 0. The receiver connects, makes the file, and closes properly. So every file has an answer.
- The next file is sent while the answer is on the way, but its end waits for it, so never more than one is unanswered. To wait first cost 17 to 32 %, this nothing.
- "Saved" means: under its final name in the folder. It does not promise that the disk has written it out; a power cut a moment later can still take it.

| With | What it sees | What we say |
|---|---|---|
| KDE Connect on a phone or a computer, either direction | The same packets, bytes and closes as today. One more name in a list, which is only a hint there | "Sent". If the connection breaks off, the last file that was sent may be missing. "Send again" takes it along |
| An older Weave that receives | It does not list the name, so it gets today's packets | "Sent" |
| An older Weave that sends | It does not list the name, so we close as today | on the receiver nothing changes |

**`deskweave.files.rest`**, the second new name, comes with 22c and means: "I remember your last job, and whether it was stopped here." Incoming for one that receives,
outgoing for one that sends. Only then each packet of a job has `job`, the number of its first packet, and `place`, which of its files this is, from 0. The question after a break has
`rest`: true, too. The field `again` stays what it is: the same offer once more, on a new link.

## Begin again, or go on in the middle

**Begin again.** It leaves nothing behind at the receiver. **Is it still the same file?** The sender keeps its size and time. If one of them is another now, it is not
sent, and the job ends with that reason: somebody chose the file as it was. No file is ever put together from two moments.

To go on in the middle, the receiver would have to keep unfinished files, and both would have to prove with a checksum that the first part is the same. That saves at most
80 s for 4 GB at 50 MB/s. If large files over a bad Wi-Fi show the need, that is a plan of its own.

## 22c and 22d: going on after a break

**The rule: a stop is never taken for a break. So the sender does not guess, it asks, and in doubt the answer is no.**

- **When it asks:** both have `deskweave.files.rest`, and the connection of a file ended without the answer, or was silent for 30 s. Not if the right was taken away, the device was unpaired, sending was turned off,
  or a file here cannot be read: then it ends as today.
- **What wakes it:** the link that comes back. The question goes out at once. If nobody answers while the link stays, it comes again after 2 s, then more and more rarely, up to once a minute; a new link begins anew. If it was lost with a link, it goes out on the new one. A question that comes too
  late finds its port closed, and the next one follows. That costs nothing, so only a break of a file counts as one, and the port need not stay open.
- **The question** is the packet of the first file that is not confirmed, with `job`, `place` and `rest`. The rights are checked again before it. The receiver connects, and the sender sends nothing yet. The
  receiver remembers one job for each device, in memory, with the last place that is saved and whether it was stopped. It decides only when the question has its turn, not when it comes in. The question waits its
  turn behind an old try that still runs, so that one is over first, saved or not:

| What the receiver knows then | Its answer |
|---|---|
| The job, nobody stopped it, and this place is not saved | A byte that means "go on". The file comes, and the others follow |
| The job, and this place is saved | A proper close: it is here. So no file comes twice |
| The job was stopped here, before, in or after the break, or this file could not be saved | A byte that means "no". The sender ends the whole job. That stays so until a new job |
| It does not know the job, as Weave was restarted there | "No", too: nobody can say any more whether it was stopped |

Any other end is one more break, and the sender asks again. That is safe, as the receiver remembers.

- What works today stays: a file that is offered on a new link within 8 s needs no question, also after a restart there.
- **While the sender waits for the answer to a file**, (22a) a link that is lost or replaced shortens that wait to 15 s of silence: the connection of a file can outlive a short break. Then "Not sure if it arrived".
- **The rest** has its own totals, so that the receiver does not miss the files it has. The places count on. **A folder** counts as one file and begins again as a whole.
- **How long:** 24 hours after the last break, or until the eleventh break in a row without one more file that arrived.
- **What it holds:** paths, sizes and times. No open file, no buffer and no port. Later jobs for the same device stand behind it: the receiver remembers only the last one, so they would take its place. Dragged files wait, too.
- **"Cancel" is on both sides** while files move. While a rest is only awaited, the sender has it, and the receiver sees what has arrived and has no button. The command `files cancel` can still stop it there: that marks the job as stopped.
- **The receiver promises nothing.** It says "The rest may still come", which is always true, so it needs no timer to take that back. If the job ends at the sender, by a stop or an error, the sender says so with an
  empty packet `deskweave.files.rest`, and the receiver stops saying it. If the sender's computer was restarted, nobody says it.
  So the app gives the sender 30 seconds after it is back. If nothing has begun by then, it says "Not finished".

## What people see

| Moment | Sender | Receiver |
|---|---|---|
| On the way | "2 of 5, 40 %" as today | as today |
| All bytes have left | "Being saved there" | as today |
| The end, with an answer | For ten seconds "3 files arrived", with a tick | "5 files are in Downloads" (21d) |
| The end, without one | For ten seconds "3 files sent", without a tick | as today |
| Not saved there | "Not finished". "It does not take the rest. It was stopped there, or it could not be saved, or Weave was restarted there." The pop-up also says "2 of 5 files arrived" | as today, with the reason |
| The break, at once | "Disconnected", "2 files waiting", with "Stop" | In the app "Disconnected", "2 of 5 arrived", without a button. The pop-up also says how many have not come |
| The end after a break | "3 files arrived", as above | "3 files are in Downloads", as the rest is a job of 3 |
| Stopped there, or its Weave was restarted | "Not finished". "It does not take the rest. It was stopped there, or it could not be saved, or Weave was restarted there." | as today |
| Stopped here | "Stopped", "2 of 5 arrived" for ten seconds, and nothing to press | as today |
| Stopped here after the last byte of a file | "Stopped", "One more may be there" | "1 file is in Downloads": a whole file is never thrown away |
| 24 hours, or the eleventh break | "Not finished". "It did not come back." or "The connection breaks off again and again." With "Send the rest" | - |
| Quit Weave while something waits | No question. Below "Quit" stands "Files are still on their way. If you quit now, they stop.", also for what waits. "Turn off for now" says it, too | the same |

- The receiver says that the rest may come only if the sender lists `deskweave.files.rest` and nobody stopped it. From others it says what it says today. `files` tells programs so with `restMayCome`.
- `deskweave files` shows `arrived`, `sent` and `waits for the device`. The answer of `files` gets `confirmed`; a job that waits for the device has the state `waiting`, as
  one that waits its turn, and the `why` `away`.
- `unsure` in the answer of `files`: all of a file has left, and nobody has said whether it is there. It stays when the job ends without that word, also after
  a "no", as that can mean that Weave was started again there. A folder that is stopped here while it is saved there counts, too. The app says then that
  something may be missing, also after one more try that failed before anything arrived. The pop-up says how many arrived, and that one more may be there.
  The app says the same when Weave ends here while files go: what it knew last can be old.

In the app this stands below the device on the map, in two lines, with the button on its screen if that is large enough. The reason and
the list are on its page, and no longer in the line on top. "Not finished" stays until something new goes to that device, or
the app is closed. Then nothing offers the rest any more. All that waits for one device is counted together, and one "Stop" stops it,
the last one first, so that none of them has its turn in between.
What something else has sent, such as the menu of the file manager, is told the same way, but without "Send the rest": the app does not know where
those files lie.

## If the other computer is hostile

It is paired and may send or get files. It can lie, and then "arrived" is wrong, but only about files that it was given anyway. Names are cleaned as today, and nothing is overwritten. Beyond that:

| What it could try | Limit |
|---|---|
| Never confirm | The sender gives up 5 minutes after the last sign of life, as for a folder. Only the jobs for this device wait |
| Break off again and again, so that we read and send for ever | it goes on after at most 10 breaks in a row without a file that arrived, and 2 s between two questions |
| Break off to get what a file says later | Its size and time have to be the same as before. For a folder only the number of files and the sum of their bytes are compared, once more right before it goes out, so a file exchanged for another of the same size goes out |
| Fill our memory with waiting jobs | 16 jobs for each device and 10,000 files in each, as today. Only what somebody here sent is in them |
| Fill the disk by breaking off | Nothing unfinished stays, as today. The free space is checked for each file |
| Find out with a question which files are here | Only `job` and `place` of its own last job are compared, never a name or a size |
| Go on after somebody stopped it | The receiver refuses that job. A new job is a new one, as today, and can be stopped again |
| Get files after its right was taken away | The right is checked again before each file. Unpairing ends what waits |

## Size and speed

- No new package. **Planned: at most 24 KB more in the Windows service for all parts together. Measured: 29 KB**, 7.5 for 22a and 22b and 21 for 22c and 22d.
  That is more than planned. It was taken because our own logger has made the service 22 KB smaller meanwhile. The limit in `scripts/budget.ps1` is not raised for it.
- Nothing at rest: no thread, no timer. A waiting job costs its list and the timer for its end; at the receiver nothing runs.
- One more answer for each file. **To measure first, in 22a:** 1,000 files of 10 KB and one of 1 GB, before and after, over a real network and with 5 ms of delay.
  To wait for each answer first was more than 10 % slower, so the next file runs meanwhile.

## Steps

| Step | What | Done when |
|---|---|---|
| **22a** | `deskweave.files.saved`, the answer, the empty file, `docs/protocol.md`. `files` tells `confirmed` | The tests below, and the speed |
| **22b** | The words: app, pop-up, command | Every line of the table without a break, drawn in the smallest and largest app |
| **22c** | The receiver: `deskweave.files.rest`, the last job of each device, the four answers, "Cancel", `docs/protocol.md` | Each line of that table with a made-up sender |
| **22d** | The sender waits and goes on, and the words for the break on both sides | 40 of 40 after 40 s and after 90 s; not one that was stopped. By hand: close a laptop in the middle |

## Tests

- **22a:** two Weaves; one that lists the name and one that does not, in both directions; a phone in the emulator, with the packets and closes compared with those from before; the receiver is killed after the last
  byte and before the final name: not "arrived"; a full disk; a slow disk with a busy byte; empty files, also as the last one; a cancel on each side in the last moment; a receiver that never answers, and one that
  closes without the proper end.
- **22c:** the four answers; a question while the old try still runs, with some and with all of its bytes; a stop right before, in and after the gap; the job of another device; a folder.
- **22d:** gaps of 40 s, 90 s and 10 minutes from Linux, a Mac and Windows, a break while the question waits, with and without a link that outlives them; the receiver's 30 s end first; another address; a break
  while the answer is awaited; a restart of the receiver: it ends and says so; a restart of the sender: nothing goes on; cancel on each side, unpair, a right taken away and quit while it
  waits; a file that has changed or is gone; 10 breaks in a row; a phone and an older Weave: as today; wake-ups while it waits.

## Not here

- Going on in the middle, going on with a phone or an older Weave, a confirmation from phones, and sending to a computer that is away at the start.
- A job that outlives a restart of the sender. After it nobody says anything about the files that waited.
