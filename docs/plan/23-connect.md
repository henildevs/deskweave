# 23: Connecting, the new walk

A person opens Weave on two computers, types one number of four digits, chooses on ONE of them what to share, and is done. The pictures and the words come from the approved design; this plan says what the program needs for them. It replaces the pages of `06-window.md` for connecting two computers.

Phones have no page in the new walk. What the service can do with a phone stays as it is.

All five parts are in `main` since 29 December 2026 (#278), and in no version yet.

| Part | What | Where |
|---|---|---|
| 23a | the number | service: `number.rs` |
| 23b | one computer sets up both | service: `setup.rs` |
| 23c | the ribbons as cloth | a small crate, `crates/deskweave-cloth` |
| 23d | the pages | app |
| 23e | the clipboard one way only | service: one right for each direction |

Switches: 23a and 23b belong to what every build has, as pairing does. An administrator who locks a right locks it here, too.

## 23a: The number

Between two computers with Weave there is no request and no yes any more: typing the number is both. `kdeconnect.pair` stays for everything that does not name `deskweave.number` in its capabilities. A computer that names it in one of its two lists never pairs by `kdeconnect.pair`, in both directions: a request is answered with `pair: false`, which also still ends a pairing. Neither the app nor a pop-up offers a yes for a request by `kdeconnect.pair` any more, whoever sends it and whatever it says it is; only the command `deskweave` can still give it. So nobody gets around the number by saying less about himself.

**Only while the page is open.** A computer takes part only while its app has the page open (`number open`, held by that control connection; it ends with the connection). It tells each computer it is linked with but not paired: `deskweave.number.ready { state }`, again when it changes, and when a pairing with it ends while they are linked.

**Who shows it.** Of those that are ready and that it sees, the one with the greatest ID shows the number. "Show it here" makes this computer show it, the others then type. The last press counts: one that shows it for "Show it here" stays with that until another one begins to show, or its page closes. If both press at the same moment, the one with the greatest ID shows it. "Show it here" is always there while this computer types. If several show one, the person says which: a number is tried with that one only, never with all, so that many computers cannot make many guesses. A computer that was put aside with "Not this one" counts as not there, on this computer, until the page closes or somebody here brings it back; it hears `away`, so it goes back to looking by itself. The page says that it was left out, with a button for each of the last four, and typing its address brings it back, too. The other computer cannot undo it: it says where to press. In `devices` it is not `ready` again until it has said `away` itself, its link has ended, the page here has opened anew, or it was brought back, so it is not offered again right after the page closed.

**One number for the whole screen**, made by the system's random generator, 0000 to 9999, each as likely. It is good for one try only: after a try, right or wrong, there is another one. Only one try at a time; a second one hears `busy`, and that changes nothing for the first. After three wrong ones, whoever made them, no number is shown and none is taken until the person presses "New number". For 10 minutes after such a stop each "New number" is good for one try only. This is counted in the service; closing the page or the app does not start it anew, a pairing does. The one that types counts its own wrong ones too (those after its `answer`), for each device on its own: after three it says `stopped` with the ID of that one, as if it had stopped, and takes no `type` for it until its page opens anew or that one goes from `stopped` to showing again, which is "New number" there. A pairing that ends while the link lives lets both take part in the number again at once. One `type` is exactly one `try`: the service never repeats it, also not after a broken connection. The app may repeat it only after `busy`, as then no try was made.

**Every try counts** from the moment `go` is sent: any end other than `paired` is a wrong one and makes a new number, whether by `end` with any reason, by time, by a broken connection or because a page was closed on either side.

**The check.** Neither side ever sends the number, or anything from which it can be worked out, also not after a wrong try. This is what a PAKE is for: both sides work out the same secret only if they have the same number, and one try tells an attacker no more than whether ONE number was right. We take **CPace** as draft-irtf-cfrg-cpace-21 of the CFRG of the IRTF describes it, with `ristretto255` and SHA-512, in the initiator/responder form (`transcript_ir`, not `oc`), over the TLS connection that is there already. A, the initiator, is the one that SHOWS: its point goes first.

- `curve25519-dalek` 5.1.1, without its default features and with `zeroize`, does the arithmetic (`ristretto255` only); SHA-512, HMAC and random bytes come from `ring`. What is ours are the few lines of CPace between them, in a file of their own, checked with the test vectors of the document.
- The password is the four digits as ASCII, with leading zeros. The session is the 32 random bytes of the one that types, then those of the one that shows, 64 raw bytes. The channel is `lv_cat` of the text `weave number 1`, the public key (SPKI) of the one that shows, and that of the one that types. Lengths in LEB128, as the document does it. ADa and ADb are empty. A scalar is 32 random bytes with the top 4 bits cleared (8.3). Two equal keys, or two equal random values, end the try before it begins.
- Four packets:
  1. `try`: the one that types sends its random bytes.
  2. `go`: the one that shows sends its random bytes and its point.
  3. `answer`: the one that types sends its point and a proof, as section 10.4 has it: `mac_key = SHA-512("CPaceMac" || sid || ISK)`, and the proof is HMAC-SHA-256 over `lv_cat(own point, "")`.
  4. The one that shows compares the proof. If it is right, it saves and sends `end` with `paired` and its own proof. The one that types saves only after comparing that one.
- If K is the neutral element, the try ends; that covers a point that is not one, and the neutral one. Two equal points end it, too. All values are compared in constant time, and wiped after use where the library can do it.
- If saving fails on one side, it says so and the pairing ends on both. Who believes alone that both are paired hears `pair: false`, as today.
- The public keys are those of the TLS connection. Somebody in between has other keys, so another secret on each side.
- A try has 10 s in all.
- What is not expected, comes twice or in another order ends the try. A `try` for one that does not show a number is answered with `closed` and does not count. All values are exactly 64 small hex characters. A body has at most 512 bytes, checked before it is read. These packets are the only new ones that are taken before a pairing.
- A number that is not four digits is refused before a try, in the app and in the service.
- `docs/protocol.md` gets one worked example with all values, and a test that works it out.

The chance of somebody without the number is 1 in 10,000 for each try, and 2 in 10,000 for one that stands between both, as it has one try on each side.

A comparison bit by bit with HMAC alone, as Bluetooth LE does it, was looked at first: each wrong try shows a part of the number, so the chance is several times as large, and grows when a person types the same number again.

| Packet | Body |
|---|---|
| `deskweave.number.ready` | `state`: `looks`, `shows`, `types`, `stopped` (after three wrong ones), or `away` (the page is closed, or this computer was put aside) |
| `deskweave.number.try` | `random` |
| `deskweave.number.go` | `random`, `point` |
| `deskweave.number.answer` | `point`, `proof` |
| `deskweave.number.end` | `why`: `paired` (with `proof`), `wrong`, `busy`, `closed`, `not_saved` |

All but `away` count as ready. One that is `stopped` still counts as the one that shows.

**Budgets.** The check needs the arithmetic of a curve: about 66 KB more in the service on Linux, measured. Two limits are raised for it, nothing grows at rest: the service without features on Linux from 2,117,632 to 2,150,400 bytes (it measured 2,132,504), and the service on the Mac from 2,617,344 to 2,650,112 (2,624,392). After the repairs of the review the service on Windows needs a few KB more, too: from 2,650,112 to 2,662,400 (it measured 2,644,480 at first, 2,654,208 at the end). The others stay. Looked at and not taken: only the serial backend of `curve25519-dalek`, 8 KB less, as it needs a switch for every build and saves too little.

**Control socket:** `number` with `do`:

| `do` | Also | What |
|---|---|---|
| `open` | [`show`] | the page is open; for as long as this connection lives, which then has no time limit. `show: true` is "Show it here" in the same step, so that the other one does not show a number for a moment |
| `close` | | |
| `show` | | "Show it here" |
| `new` | | "New number" after three wrong ones |
| `type` | `id`, `number` | answers when the try is over: `paired`, or refused with `wrong`, `busy`, `gone`, `closed`, `stopped` (three wrong ones typed here) or `not_saved` |
| `aside` | `id` | "Not this one" |
| `back` | `id` | "Not this one" was a mistake: it counts again, and all counts of wrong tries stay |

`devices` gets `number`: `null` while the page is closed, else `{ "shows": "4827" or null, "wrong": 0..3, "stopped": null, "here" or an id, "from": [ids of those that show one], "aside": [ids of those that were left out here] }`. Each device that is linked and not paired says whether it is `ready` (yes or no), also while the page is closed here: "Your desk" offers it, no more. The number is never in a log, and never in the answer to anybody but the program of this user, as everything on this socket.

## 23b: One computer sets up both

After the number both know that a person sits at both. For the next **10 minutes**, and only after a number, one of them may choose for both. Nothing is on before.

- **Who asks:** the one that typed. "Choose here" on the other one moves it: `deskweave.setup.take`. If both take at the same moment, the greater ID has it. Only the one that has it may send `choice`. `take` carries `turn`, which counts up, so that a late one changes nothing; the greater ID only decides at the same turn.
- **A choice** names things and one way: `control`, `screen`, `clipboard`, `files`; `both`, `to` or `from`, seen from the sender: `to` is that the sender controls the other one, sees it, and sends files to it. The other one turns its own rights for this one device on or off to match, saves them, and answers with what is on now, what is locked by its administrator, what it cannot do, and what its system still has to ask. A thing whose question is still to come is in `asks`, not in `on`: its right stays off until `ask`, so that no question comes before its page. A thing of which the chosen way is locked counts as locked. The sender does the same on its side only for what is `on` there, so that never only one side has it.
- The clipboard goes one way since 23e. Both parts come out together.
- Only these four things, and only for the device that asks. The names of the rights on both sides stand in `docs/protocol.md`, for each thing and each way:

  | | `to`: the sender acts on the other one |
  |---|---|
  | `control` | its mouse and keyboard go over |
  | `screen` | it may ask to see the other one's screen; each look is still a question there |
  | `clipboard` | what is copied on it arrives at the other one |
  | `files` | it sends files |

- It never changes another device, a switch for all, a lock of the administrator, "Always" for the screen, the folder for files, a name, a colour or a pairing. The place goes only through its own packet. No packet makes this computer ask its system something: only `setup ask` here does.
- It goes on without the page, because the person may have closed the app on the one computer while sitting at the other. Then a pop-up names the device and says what is shared, each time something is added.
- **It ends** with "Done" on either computer, with 10 minutes since the number, with a restart, with unpairing, with another certificate for this ID, or when somebody changes a right for that device by hand. It begins only after a number, never after `kdeconnect.pair`. After its end a `choice` is refused with `over`. Then each side decides for itself again, on the page of the device.
- A changed right ends the link for a moment. So the one that asks tells everything again at each new link; the same choice twice changes nothing.
- If the connection breaks it goes on within the 10 minutes when it is back. After them: "Not finished".

| Packet | Body |
|---|---|
| `deskweave.setup.take` | `turn`: number, the first is 1 |
| `deskweave.setup.choice` | `things`: list, `way` |
| `deskweave.setup.is` | `on`: list, `way`, `locked`: list, `cannot`: list, `asks`: `accessibility`, `controlled`, `controls`, or empty; `refused`: boolean; `desktop`: `gnome`, `kde` or `other` |
| `deskweave.setup.page` | `page`: `share`, `system`, `place`, `go`, `over`, `back`; from the one that asks, so that the other one shows the page that belongs to it |
| `deskweave.setup.end` | `why`: `done`, `over`, `changed` |

`asks` is sent again whenever it changes, so the waiting page goes on by itself. The place uses the packet that is there (`deskweave.kvm.place`). The system is only asked after its page was read: `setup ask` starts it.

The setup packets are in no list: `deskweave.number` is the sign that a computer knows them. They are taken only from a paired computer.

**Control socket:** `setup` with `do`: `take`, `choose` (`things`, `way`), `page`, `ask`, `done`, and always `id`. Each device in `devices` gets `setup`: `null`, or `{ "asks_here": bool, "page", "on", "way", "locked", "cannot", "here", "there", "seconds": left, "waits": bool, "ended" }`, all seen from the computer that reads it. `here` and `there` are `{ "asks", "desktop": "gnome", "kde" or "other", "refused": bool }`.

**Also:** one saved yes or no, whether the start at login was asked or switched before (`settings`). And one pop-up when the other computer pressed "Done" while the app is not in front here.

**Order:** first everything on the computer that asks, then the other one: the page before the first start (only where the system will ask), looking, the number, what to share, Accessibility on a Mac, the side; then on the other one what its desktop asks, `controlled` before `controls`; then trying it, over and back. Without mouse and keyboard it is finished after what to share. For one computer more, the side is asked on the computer that has the others already.

**Budgets.** Choosing for both and the clipboard one way are about 38 KB more in the service on Linux, measured; 2 KB of that are the clipboard. Three limits of the service are raised once for both. Nothing runs at rest, and the memory of the service stays as it is (460 KiB of its own at rest).

| The service | 23a | with 23b and 23e | Limit before | Limit now |
|---|---|---|---|---|
| Linux | 4,338,600 | 4,378,128 | 4,354,048 | 4,407,296 |
| Mac | 2,632,584 | 2,661,440 | 2,650,112 | 2,670,592 |
| Windows | 2,654,208 | 2,684,928 | 2,662,400 | 2,695,168 |

A build without anything to share has nothing of this: 4 KB more, below its limit. Looked at and not taken: the calls to the portal of the desktop in the program once in place of seven times, estimated 8 to 10 KB less. That is work for the next tidy-up.

## 23e: The clipboard one way

- **Four rights in place of two**, as files have it: `clipboard-receive`, `clipboard-send`, `clipboard-images-receive` and `clipboard-images-send`. The images need the text of the same way. The gate, the lists for the other side and the setup follow from the table in `features.rs`.
- **The two old names stay good and mean both ways:** in what is saved, in the file of an administrator (a lock on `clipboard` locks both ways), and in what people type. So nobody gets more or less by the update. A choice is saved with the new names from then on. An older version does not know them: there the clipboard is off until it is allowed again, and nothing goes that was not allowed.
- What was copied while nobody gets the clipboard is not sent when somebody gets it later.
- Without a phone in mind there is no code for one: its packets are the same, and each way counts for it, too.
- The service still looks at the clipboard when it only receives. Else the same text from the other side would not count as new after something was copied here. On a Mac that is the check twice a second while such a device is connected, as before with both ways.

## 23c: Cloth

Both ribbons are worked out from tables and one piece of 52 x 52 in grey, cut into about 20 pieces, and only those that change are drawn again. Measured in a trial: 0.75 to 1.05 ms for a picture at 1060 points, 2.7 to 4.0 ms at 2120. Its own crate, because only this one is built for speed (`opt-level = 3`); that costs no size. Nothing moves and no timer runs while nothing happens. All six colours of Weave.

## 23d: Pages

- **Before the first start the app does not start the service**, so nothing listens and no question of the system comes. It shows the page that says what will be asked, and "Go on" starts it. It counts as the first start while there are no settings and no device.
- The state comes from `devices` alone, so a page is right after a restart of the app, too.
- The words and the order are those of the design. What is not drawn yet uses the nearest page that is.
- Trying it: after 15 seconds, only on the computer whose mouse should go over, it says what stands in the way if the service knows it, and else offers the side again, or later.
- A name of 16 letters or more is "the other one" in a sentence, and ends in "..." on a picture.
- What is shared is one line of small pictures, "Shared with ...:": mouse and keyboard as one, clipboard, files, and the eye only where "Always" was chosen for the screen. The word comes below a picture when the mouse is on it. Clipboard and files say "only to ..." there if they go one way. Mouse and eye never do: they always mean what the other one may do here. The line leaves out what the page says already, but never the eye: every other word for the screen means that it asks first.
- If the two differ about the side, the page asks which side it is, and says what each of them has. Whoever presses "Choose the side", on either of the two, chooses for both from then on, and that side counts on both, also after an earlier choice and also if it stays the same. This is so while the two are being set up. No place is taken from a third computer: then the page comes again, and another side ends it. Such a side is forgotten where somebody had chosen, and moves nothing later.
- What goes away: the pages for the code, for clocks and for the yes of the other computer, between two computers.

## Is it done?

- Two services in the tests: the right number pairs both; a wrong one pairs none and there is a new number; three wrong ones stop it, then each press is good for one; every kind of end counts; the test vectors of CPace; points that are none; somebody in between with own keys is never paired; the way of `kdeconnect.pair` is closed between two that know the number, and for one that hides it there is no yes in the app; each packet twice, missing, in another order, too long; the page closed in the middle; the connection lost at each step.
- A `choice` without a number before, after 10 minutes, from the one that does not ask, for a locked right: nothing changes.
- The whole walk in the app with two services, on Linux, Windows and a Mac.
- Before and after: size of service and app, memory, processor at rest and while the ribbons move.
