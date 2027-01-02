# 11: See the other screen

First only looking. Using the other computer from here is a plan of its own (11j). Local network only, but nothing here takes a device for its address, so
the internet stays possible.

The numbers come from trials on rented machines and in containers, without a real graphics card or a real Wi-Fi. TwinDesk: behaviour only, no code (issue 60).
It is in no version yet. How far each step is in `main` stands under [Steps](#steps).

## What a person sees

1. On the page of a computer: "See its screen". If the other computer does not allow it, the page says where to turn it on there.
2. There: "MacBook wants to see your screen. It sees everything on every screen here, messages and passwords too." with **Once**, **Always**, **No**. No button stands out.
   If the app is closed, the service opens it with this question.
3. A view in the colour of that computer opens. Its bar says "You are looking", with full screen and Close.
4. The computer that is seen says so the whole time, in the app, on the map and in the menu of the icon: "MacBook sees this screen", or "sees all 3 screens" if it can choose from so many, with Stop.
   The sign stays for at least five seconds.
5. If there is no picture, a sentence says why. Never a bare black picture.
6. The page of the other computer says when it last looked: "Last looked today from 10:38 to 10:52", small, below "Sees your screen without asking", or below "Your screen" if
   that row is not there. While it looks: "Looks at it now", with Stop. It is there also when that computer is off, then as
   "Last looked at your screen today from 10:38 to 10:52". It never looked: no line.
   If there were others, the line goes on: ", and 2 more times since 28 December", or ", and 1 more time on Monday". It does not say how long they took.

## Decisions

| Topic | Decision | Why |
|---|---|---|
| Program | One new one, `deskweave-media`, for both ends: `show` takes the picture, `view` shows it. The service starts it, and it lives only while somebody looks | A crash ends the picture; mouse, clipboard and files go on. The service, which always runs, gets nothing heavy. To start the service's own file once more would save about 1.5 MB, but a Mac takes such a process for the app itself (plan 18b) |
| How a picture is made | Our own changed tiles, 64 x 64, **without loss**, LZ4, and "copy from there" for what scrolled up or down | Text is exact, colour included. 2 to 5 ms for a picture at 1920 x 1080, H.264 in software 6 to 18. 12 KB of Rust, no system library, no patents |
| H.264 | Later (11i), only by the graphics card and only for large moving parts, if both have it. Never in software | A film on the whole screen would need 25 to 35 MB/s with tiles (estimated) |
| The way | QUIC (`quinn`), one stream for each part of a picture and one lasting one for small messages, a window by a rule of our own (see "What may be in the network"). Only in `deskweave-media`, never in the service | See the table below. It costs 0.42 MB. Its library had 12 security reports in all, 10 of them this year, so updates come quickly, and both ends are fenced on Linux and macOS (S14) |
| WebRTC (`str0m`) | No | 3.4 MB, and the slowest in the trial |
| The view | `winit` and `softbuffer`, not Slint. On a Mac a layer of our own on memory that the graphics card reads (`IOSurface`) | 8 % of a core instead of 43 at 60 pictures a second. On a Mac `softbuffer` makes a new picture each time, and macOS converts the colours of all of it: with a mouse that moves that took most of a core |
| Words in the view | The app draws them. Only the app can ask to look, so it is open then, and it has the letters for every language. With the request it hands over each sentence and the name as a small picture (16 levels, no colour), for its scale. The view lays them on its bar. On a screen with another scale it makes them larger or smaller itself | No font library, and the fence needs no file. On another scale they are a little soft |
| Title bar | The one of the system. Where a desktop gives none (GNOME on Wayland), our bar moves the view and closes it, too. The buttons also work with Tab and Enter | |
| The pointer | On Linux beside the picture, as shape and place, and the view draws it. On macOS and Windows in the picture until 11j | Beside it, moving it alone costs no picture. In it, it costs one or two tiles, and the system does the work |
| The size | All of the picture is shown, and it fills the view: smaller or larger, and it keeps its shape. In full screen it reaches the edges. Only a difference of up to 4 dots is left as it is, so that no letters become soft because a desktop rounds. The view opens as large as the screen over there is for a person (its dots, with both scales), and takes at most nine tenths of this one. A sign in the bar changes to dot for dot and back, and is there whenever the two differ. The cubic weights of Catmull and Rom, in the colour values as they are. On a Mac the system makes it larger: the picture has a layer of its own with its own dots, and the bar has another one, which stays sharp. Before that the picture becomes a little sharper (each neighbour counts 1/16 against a dot) | Looked at with text at 187, 80, 67 and 50 %: the nearest dot loses strokes, the mean of the dots makes stems uneven, straight lines between the dots are soft. The system has only such lines, but after the sharpening one hardly sees a difference from our weights. While large parts move, the mean of four dots is enough; 150 ms after the last of them all of it is sharp. On Wayland, `wp_viewporter` could do the same as the Mac, but that needs a surface and memory of our own beside those of `winit` and `softbuffer` |
| What is drawn | Only what looks different from the last time | A mouse that moves all the time took 13 % to 34 % of a core before |
| Heavy parts of a system (PipeWire, ScreenCaptureKit, Direct3D) | Only in `deskweave-media`, PipeWire loaded at run time | Without PipeWire everything else still works |
| Several at once | One session on a computer, in one direction. Everybody else hears "busy" | |
| Which display | The main one first. With several, a button in the bar has a small screen for each and goes on to the next one: on Windows, macOS, X11, sway, Hyprland and labwc (11h). One that is turned is not among them on Wayland yet. Where the desktop or macOS lets the person choose, that one | No second question and no list: whoever says yes says it for all screens, and the sign says how many they are |
| Screen switched off, sleep | Looking keeps no screen on. A display that only goes dark does not end the session: it goes on when the display is back. A reads that it is dark where we can know it. On sway and labwc that is only sure for somebody who connects while it is dark: if it goes dark later, we often cannot see that, and the last picture stays | |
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
    SB->>SA: asking, at once and always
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
    MA->>MB: "Part 40 is here", "Picture 12 is drawn"
    Note over SA,SB: Any end: the service closes the line and kills what is left after 1 s
```

- **The service of B** decides, asks, shows the sign, and starts and ends `show`. **The service of A** starts and ends `view`.
- Service and `deskweave-media` are tied by a private line, one line of JSON for each message, as `mac_icon.rs` does it. When the service ends, a thread of its own in
  `deskweave-media` hears the end of the line and stops the process. On Linux also `PR_SET_PDEATHSIG`, on Windows a job object that kills on close.
- **The keys.** Each side makes an Ed25519 key with ring for one session. The services exchange the public halves over the paired link. Each side takes only this one key
  (RFC 7250, in rustls). B is the TLS client, although A asks: so B knows whom it talks to before the first picture leaves. A call that fails does not use the session up.
- **The firewall.** The services open the UDP sockets, on the ports for files, and hand them over. Both ends send first (A one packet through the plain
  socket, before `quinn` gets it), so that the answers come through where only outgoing packets are allowed. Tried on Windows Server 2025, Windows 11 and macOS 26 with rules that block: whoever sends first gets the answers.
  Windows counts the socket as that of the service, so its question comes for the service only. macOS goes by the program that uses it.
- **On a Mac** `deskweave-media` gets a bundle of its own in `Contents/Helpers` (11f2), with a name of its own, as `deskweave-icon` has one. macOS then asks for the permission of Weave,
  tried. `view` stands in the Dock, `show` does not.
  The fence of the view lets it tell the Dock once, while it begins, that it is there; without that its menu in the Dock has only "Force Quit". After that, and before
  anything comes over the network, the Dock is out of reach. If the Dock itself begins again meanwhile, its menu has only "Force Quit" until the view is opened anew.

## The private line between service and `deskweave-media`

This is the border between 11a and 11b. One line of JSON for each message, at most 1 MiB. An unknown word ends the session.

| To media | Example |
|---|---|
| the first line, `show` | `{"do":"show","always":true,"token":"...","socket":...}`. `token`: what the desktop gave the last time; only with `always`, and left out if there is none |
| the first line, `view` | `{"do":"view","name":"MacBook","colour":"coral","scale":1.5,"dark":true,"words":{...},"socket":...}`. `dark`: what the app shows itself at that moment; without it light |
| The other end. Before it nothing is captured and nobody is let in | `{"do":"peer","address":"192.0.2.7","port":1720,"key":"<base64>","version":1}` |
| Stop | `{"do":"stop"}` |

| From media | Example |
|---|---|
| My public key. The first line, within 5 s | `{"say":"key","key":"<base64>"}` |
| Both ends know each other | `{"say":"connected"}` |
| The desktop or macOS asks the person, or has its answer. While it asks, S3 holds | `{"say":"desktop","asks":true}` |
| `show`: the first picture leaves. `view`: it is drawn. Or both know that the display is off | `{"say":"drawing"}` |
| What the desktop wants to see the next time; only from `show` with `always`, after its answer and before the first picture. Saved in place of the old one, beside "always" of this computer. Empty: there is none. Until the desktop has answered, the old one is worth nothing. So if the session ends meanwhile, the program waits for the answer before it closes that session, but only until 0.4 s after it asked: later the desktop asks a person, and that question goes at once. It says the token before `ended`. The service saves it then, too, if there still is an "always". At most 4096 bytes of printable ASCII | `{"say":"token","token":"..."}` |
| It is over. `stopped` from `show`: somebody stopped it in the desktop, which is the same as "Stop" here. `permission` after a question of the desktop: a no to it, which is the same, too. `locked`: the desktop is locked, or gets locked. `display_gone`: also after a logout on X11 and wlroots. If the view was there, `show` says `closed`. `hidden`: S6. `no_view` from `view`: the app gave it words that it does not know, as after an update while the app was open | `{"say":"ended","why":"closed"}`, or `stopped`, `silent`, `refused`, `display_gone`, `nothing_to_show`, `permission`, `broken`, `version`, `locked`, `hidden`, `no_view` |

- **The words**, each `{"width":212,"height":28,"dots":"<base64>"}` with 4 bits for a dot, row by row, each row filled up to a whole byte: `name`, `more` (the "…" behind what has no room), `looking`, `close`, `silent`,
  `slow`, `weak`, `desktop_asks`, `waiting`, `not_here`, `screen_off`. The sentence on a card (`silent`, `desktop_asks`, `waiting`, `screen_off`) has large letters, and a smaller and softer line below it if there is more to say. 0 is nothing, 15 is the full colour of the letters. `media` picks that colour. At most 2000 x 220 dots each. The service hands them on as they are, if they have room on the line; `media` checks them. Every card is as wide as the others, and its large line breaks into lines of about the same length. A name that is too long for its sentence ends with "…", so the sentence itself is always there up to 200 %; above that a card is drawn a little smaller.
- **The function** between the two parts, in `crates/deskweave/src/screen/start.rs`: `start(role: Role, socket: std::net::UdpSocket) -> Result<Started, NotThere>`. `Started` has the `line`, which reads and
  writes as tokio does, and the `process`, which can be killed and waited for. The caller opens the socket, so it knows the port for its `yes`, and sends the first line. `start` gives back what stands
  there for `socket`; its shape belongs to 11b: on Linux and macOS the number of the descriptor, on Windows what `WSADuplicateSocketW` gives, in base64. 11a puts `Err(NotThere)` there, and 11b replaces only this file.
- The types of the lines are in `crates/deskweave-core/src/screen_line.rs`. The tests of 11a put a made-up program behind the function, as those of `mac_icon.rs` do. The whole service takes one from
  `DESKWEAVE_MEDIA_PROGRAM`, in debug builds and in the mode for tests only.
- "Since 10:38" is the clock of this computer at that moment. `unsafe` is allowed for it in `screen/clock.rs`, which asks the system for the time in its zone. If the zone cannot be read,
  there is no time rather than a wrong one.

## The packets on the paired link

Two types, because the gate of the rights goes by the type:

| Type | From | `do` | With |
|---|---|---|---|
| `deskweave.screen.look` | who looks | `ask` | |
| | | `key` | port, public key |
| | | `end` | why |
| `deskweave.screen.show` | who is seen | `asking` | the question is open |
| | | `yes` | port, public key |
| | | `no` | `no`, `no_answer`, `stopped`, `busy`, `locked`, `off`, `permission`, `no_sign`, `nothing_to_show`; also the seconds until the next question (`again`) |
| | | `end` | why |

Each one carries the number of the attempt, given by who looks, and `ask` and `asking` the highest version of the messages between the two ends that they know; the lower one counts. A packet with an older number
is ignored. An older Weave does not name the types, so the page says that the other computer needs this version. If both ask at the same moment, the request of the lower device ID stays.

**Time limits.** No `asking` or `no` within 5 s: "does not answer". The app gets 10 s to appear, else `no_sign`. The question: 30 s, then `no_answer`. From `yes` to the connection: 10 s. From there to the first picture: 15 s, else `nothing_to_show`; a question of the desktop or of macOS has 60 s of its own, else `no_answer`.
After a no or a stop 60 s until the next question, twice as long each time, up to an hour. After a question that nobody answered the same, up to 5 minutes, but never less than a wait that a no has made longer.
"Close" at A during the question closes it at B, too. As who asks could open and close questions without end, the next one then waits 5 s, and twice as long each time, up to 5 minutes.
A computer with "Always" can begin three looks at once, then one every 20 seconds, however they end. A look longer than that has paid for itself. Each computer counts alone, and who has to wait reads that it was asked just now.
For 2 s after our own program said `locked`, nobody can begin. The word of the other computer does not count for that.

## The messages between the two ends

Length (4 bytes), kind (1 byte), content, in network order. Parts come in streams of their own and can overtake each other; everything else goes through one lasting stream each way.

| From B | Content | Limit at A |
|---|---|---|
| Part | its own number, the number of the picture, and in the last one how many parts it has; the first one also has width, height and scale. Then tiles: *copy*, *same colour*, *LZ4*, *half size* (only on a slow way) | 1 to 8192 each side and at most 40 million pixels, as for a picture in the clipboard; another size at most 4 times a second. Each tile gives exactly its size, all tiles of a picture together at most the pixels of the screen; else the session ends |
| Pointer | place, or shape at most 384 x 384 with its hot spot inside | only the newest counts, so nothing piles up |
| Note | `desktop_asks`, `slow`, `weak`, neither of the two any more, the display is off, it is on again | 40 in 10 s |

| From A | Content | Limit at B |
|---|---|---|
| Got | number of the part, as soon as it is there whole | a number that was not sent, or twice: the session ends |
| Drawn | number of the picture. Only after the view has drawn it | |
| Seen | the view is visible or not. The first one also opens the lasting stream | |

**The rule for sending.**

- **Order.** Pictures are applied strictly by number, and only when all their parts are there. *Copy* always means the picture before.
- **Rate**: the bytes with a "Got", divided by the time that the network was busy with them, in stretches of at least 50 ms or one whole picture; a quarter of each new value. For each
  part the clock runs from the "Got" before it, but not before the part could be there and back at all: when it was sent, plus the shortest way so far. So neither rest nor the way itself
  pulls the rate down. A stretch counts as 5 ms at least. QUIC begins with 30 ms for the shortest way and only makes it shorter, so on a longer way the rate is too low, never too high. A stretch in which the rule held nothing back says only what was wanted, not what fits: it can raise the rate, but not lower it, unless it took 250 ms.
  So typing does not pull it down. It begins at 20 Mbit/s and never falls below 1. B measures it alone.
- **What waits before the network**: a new part goes out only while the bytes without "Got" are less than twice what the next rule lets into the network. So as much waits here as is on its way, and there is something to send while a lost packet comes again. More would only make
  the next picture later. After 2 s without a pause nothing goes out until all is there, as only then the usual way can be measured. One part has at most *rate x 25 ms*, but may always have 16 KB, and one
  part may always be under way. Parts go out in the order of their numbers, not side by side. It still counts what the view says,
  so a view that says something false makes only its own picture worse.
- **What may be in the network** (`way/window.rs`): QUIC may have *rate x (usual way + extra)* bytes out that have not arrived, between 10 KB and 1 MB, and spreads them over the way. The rule is our own.
  It knows neither a clock nor QUIC, and nothing that the view says; QUIC itself knows what has arrived. It decides after each round, which is one way and at least 50 ms. These thoughts are behind it:

  - **Usual way.** Only a packet that goes out while nothing else of ours is under way shows how long the way is without our doing. The other end confirms every fourth packet or after 2 ms, so such a packet counts for
    the whole answer that confirms it. From these come the usual way and how much it differs. A cable differs by 1 ms, a Wi-Fi with a wall by 20.
  - **Wobble or neighbour.** Where a download was there first, its queue is all that we see of the way, and that differs, too. But a Wi-Fi wobbles from packet to packet, and a queue changes slowly. So the difference
    counts at most as three times what two packets differ that arrive 30 ms after each other.
  - **Something waits** when the packets take longer than usual on average, by more than 20 ms and by more than three times the usual difference. Then *extra* shrinks by a tenth each round, but not below twice the difference:
    with less than the way really needs, less arrives, that looks like a slower network, and so on until nothing is left.
  - **Rate**: what arrived in the round. It counts downwards only while something waits. Otherwise the network could have taken more.
  - **Lost because of us.** A Wi-Fi loses up to 5 of 100 whatever one sends, a full network only what is too much. The difference shows when one sends less: so after each time we gave way, the next 300 KB show what is still
    lost, and that is the network's own. More than twice of that and 0.5 of 100 is our fault, and more than 11 of 100 always is, whatever was measured. At the start 5 of 100 are believed to be its own.
  - **Fast down, slowly up.** After losses of our own, *extra* falls to 0.4 of itself and the rate to one half, as others who share the network give way as well. While nothing waits and nothing is lost, *extra* grows by only 3 ms a round, up to
    50 ms and twice the difference: each round shows only what was sent one way ago, so a larger step would go far beyond the limit before it is noticed. The rate comes back in small steps that become larger.
  - **What still waits while *extra* is as small as it gets** is not our doing, and becomes the new usual. So the rule finds its way after a Wi-Fi changes its access point. It can still be our own doing, on a slow line while a lot is sent. Then the next packets that find the line empty are quicker: each corrects half of the mistake, and that is no difference of the line.
  - **Signs of life.** If nothing went out for 0.9 s, there is room for one packet. If the network breaks while the window is full, QUIC may not send its signs of life either, only questions at doubling distance, so a network
    that is back after 7 to 8 s is noticed after the limit of 9 s. The goodbye and the closing get room for one packet each, too.
  - **Limits.** It remembers at most 1000 packets, as QUIC also tells of some that nobody confirms.

  Measured with the real programs, two rounds of 60 s for the first two lines, one for the others. "Mouse": 125 small packets a second on the same line, which need 20 ms without a picture.

  | Line | | Fixed window | This rule |
  |---|---|---|---|
  | `delay 20ms loss 2% 25% rate 50mbit limit 200` | lost | 23 % | 0.4 % |
  | | pictures while scrolling | 179 | 235 to 238 |
  | | mouse, 99 of 100 | 50 ms, 5 % lost | 39 ms, 0.1 % lost |
  | `delay 20ms 20ms loss 5% rate 50mbit limit 1000` | pictures of a film | 146 to 159 | 177 to 181 |
  | `delay 5ms rate 50mbit limit 300` | typing beside scrolling, middle and 99 of 100 | 37 and 131 ms | 18 and 23 ms |

  **Others on the same network**: one download over TCP (cubic) that lasts as long as we do, and one call (50 packets a second). The way is 20 ms there and back, for 75 s:

  | Network, and how long it lets wait | Our part of what both get, before | Now | Call lost, before | Now |
  |---|---|---|---|---|
  | 100 Mbit/s, 50 ms | 96 % | 54 to 60 % | 1.3 % | 0 to 0.1 % |
  | 50 Mbit/s, 240 ms | 45 % | 8 to 17 % | 0 % | 0 % |
  | 50 Mbit/s, 100 ms | 91 % | 41 % | 0.7 % | 0 % |
  | 50 Mbit/s, 20 ms | 97 % | 40 % | 16 % | 0.2 % |
  | 20 Mbit/s, 100 ms | 89 % | 47 to 49 % | 2.4 % | 0 % |
  | 20 Mbit/s, 21 ms | 92 % | 40 % | 13 % | 0.7 % |

  A way that gets longer in the middle of a film: with 50 ms more the oldest picture on the screen was 0.8 to 1.1 s old, with 100 ms more 1.4 to 1.7 s.

  The price: a network that lets nothing wait longer than 20 ms is used only to about three quarters at 50 Mbit/s and two thirds at 20 when nobody else is there (before: 61 and 60 %), and beside a download on a fast network we can still get a bit more than half. Where 1 of 200 packets is lost by chance, short stretches of 4 s can fall to about half the speed. Beside a download in a network that lets much wait (240 ms), a film gets only 8 to 17 %, about 40 pictures a minute instead of 110: we give way when the wait gets longer, and the download does not. At 100 Mbit/s, half of the pictures while scrolling are older than 210 ms (before: 160 ms; with less waiting before the network, see below, 156 ms), but the oldest ones are 240 instead of 330 ms, there are 15 % more of them, and nothing is lost. Where both ends run on one busy computer, scrolling can have about 10 % fewer pictures than before.
- **On a slow way** a part of the picture goes at half size, so it comes sooner. No number of Mbit/s decides it, but the picture itself: if the way held it up for more than 125 ms, it is slow, until a whole picture would need less than that again.
  Two numbers belong together here: *twice* what fits into the network may be under way, and *125 ms*. What is under way already holds nothing up, so with four times as much a picture waits only 80 ms, and a film at 50 Mbit/s would stay exact and slow.
  Whoever changes one measures the other again: a film of 1.2 MB a picture waits about 150 ms at 50 Mbit/s and 70 ms at 100, and `a_film_is_held_up_at_50_mbit_and_not_at_100` holds both. Then each tile that
  needs more than 4 KB goes with one pixel for 2 x 2, and the view enlarges it smoothly. These are photos and films. Text and plain areas need less, so they stay as they are. Each such tile that has not changed for 200 ms comes again without loss, the oldest first. These parts and what is new take turns, so a small thing that never stops does not keep the rest less sharp.
  One of these parts is a picture of its own, and in the second after a new letter or a move of the pointer only one is under way, so the next letter waits for one at most.
  "Less sharp, because the network is slow" comes when that lasts for more than a second, and stays for at least two. Measured with pictures of 1920 x 1080 and a film of 800 x 600 in a page of text:

  | Network | | Before | Now |
  |---|---|---|---|
  | 5 Mbit/s | first picture: a page of text | 0.8 s | 0.8 s |
  | | first picture: text with two photos | 2.7 s | 1.9 s, exact after 3.2 s |
  | | first picture: a photo on the whole screen | 7.7 s | 3.0 s, exact after 10.4 s |
  | | pictures of the film in 20 s | 11 | 31 |
  | | a letter, while a photo gets exact again: half, and the slowest | 24 and 28 ms | 25 to 36 and 49 to 63 ms |
  | 20 Mbit/s | pictures of the film in 20 s | 43 | 130 |
  | 50 Mbit/s, wobbles, loses 5 % | pictures of the film in 20 s | 78 | 108 to 131 |
  | 50 Mbit/s | pictures of the film in 20 s | 104 | 210 to 300 |
  | 300 Mbit/s | pictures of the film in 20 s | 599 | 599, all exact |

  The price: until all is exact, a third more bytes go out for a photo. And a film at 5 Mbit/s is still a slide show, with less than two pictures a second. On a computer that is far too busy (20 % of a processor or less for an end) the sentence can come although the network is fast: with a film at 300 Mbit/s for 6 to 10 of 36 s. With 50 % it did not.
- **What may wait at the view**: at most two pictures without "Drawn". What changes meanwhile goes into the next one.
- **Alive** goes both ways every second if nothing else did: the PING of QUIC, so it needs no message of ours. It is the only thing that is sent at rest, and only while a view is open. Silence means that no bytes came at all, not
  that no picture was completed. At both ends the network has a thread of its own, because on Windows moving a window can hold up everything else in it.

## What must hold

| | Rule | Test |
|---|---|---|
| S1 | `Features::allows` and the policy decide, in the service, both ways | forbidden at one side, at the other, by the policy |
| S2 | The name in the question is that of the pairing. After a no: 60 s, then longer each time | flood of questions; strange letters in a name |
| S3 | **Who asks cannot answer.** While the question is open, no other computer moves the mouse or types here, also while the desktop or macOS asks. The buttons count only 0.5 s after they are there. A key presses one of them only after a second without any key, so that whoever types when the question comes up does not answer it. A computer without a mouse and keyboard of its own cannot say yes, and the sentence at A says so | the asking computer clicks and presses Enter |
| S4 | "Always" is set only as the answer to an open question. The page of the computer shows it and can only take it away. No command of `deskweave` sets it or answers | |
| S5 | The sign is there before the first picture. It counts as there if the panel shows our icon, or the app is open. If the icon is not shown, the app is the sign: after the yes it says "Leave this open while MacBook looks", minimised is enough, and closing it asks once and then ends the picture. If neither works: `no_sign`, no picture. The sign stays for at least five seconds from the first picture on, also if the look is over before, and names who looked as it was called then. In these seconds that computer may look again, another one hears `busy`. Only somebody here ends them early: with "Stop", which still ends "Always", or by removing that computer. A longer look takes its sign with it | no icon; the app killed. If the service is killed, the capture ends within 1 s |
| S6 | Nobody looks: no sign (but the five seconds of S5), no process, no permission in use. A view that is hidden (the table below says when) stops the capture at once. One that is only covered gets slow, and counts as hidden after ten minutes. 30 s after that the session ends, both sides hear `hidden`, and A has to press again. Only the first picture comes in any case, and the 30 s begin with it: A may work on elsewhere until B has answered | GNOME's own sign stays 5 s |
| S7 | Stop works within 1 s without network and without the view: else the process is killed. At the computer that is seen it means "not now": "Always" is over for the other one, and it waits as after a no, so the next time is a question again. It goes by the computer and not by the session, so it counts also when that has just ended. Closing the view, a lost link, sleep and the end of the service leave "Always" as it is | an end that never answers; one that asks again without a pause after Stop |
| S8 | **A lock, another user, logout or sleep always ends the session** within 1 s. After the unlock A presses again, and "always" answers without a question. Where nothing tells us about a lock (sway, some lockers on X11), the lock screen itself may be seen, but never what is behind it. **At the end that looks** its own service hears of the lock and ends the view: `locked_home`. On Linux the login service tells it (`LockedHint`), at a real lock and not when a screen only gets dark. GNOME and KDE set it. Where the lock screen does not tell the login service, or there is none, only S6 can end it: seen after about 10.5 minutes with swaylock (it covers the view), and after 30 to 35 s with five lockers on X11 without a compositor. **On X11 with a compositor the look goes on behind such a lock** (tried with i3lock, slock and those of XScreenSaver, Xfce and MATE). Windows and macOS are asked once a second | each desktop, and the list in `scripts/x11-lockers.sh` |
| S9 | Unpaired, forbidden, turned off, or the link lost or replaced: it ends, and the sentence says which. With the first three "always" and the token of the desktop are forgotten ("turned off": everything off for now). The desktop keeps its own note of the yes, as the portal has no call to take one back; without the token Weave cannot use it, and the desktop asks again. A changed policy counts after a restart, as everywhere | while it runs, and after a restart |
| S10 | Silence: after 5 to 7 s the picture gets darker and says so, after 10 s it ends. A way that is back after 7 s goes on | cable pulled; a large picture on a slow way must not end it |
| S11 | The shared display goes away: it ends. Never another one by itself. Another one comes only when the person who looks presses for it | the shown one of three goes |
| S12 | Full screen only by a press of the person who looks. Escape always leaves it, and the name of the computer stands there for a moment | |
| S13 | No picture, title or token in a log. No core dump of `deskweave-media` | |
| S14 | A fence around both ends, put up by the process itself in two parts. Linux, on every desktop: seccomp for all threads at once. The first part comes before the call and is against other programs and against waiting for connections. The second one comes once everything is open, and is also against opening and changing files and against new connections. No picture and nothing of a picture is read before that. On GNOME and KDE the end that is seen has both before the call, because the line to the desktop lies in another process. Not Landlock: on most kernels it counts only for the thread that asks, and those of PipeWire are there before. macOS: a list of all that is allowed (`crates/deskweave-media/src/fence/macos`), one for each end, put on before anything comes from the network; without it the session ends. The service hands over the line, the socket and the log, no other open file, and four values of its environment. For the view it tells macOS that this program is not a part of Weave; where macOS cannot do that, there is no view. Windows (11g): the service puts it up when it starts them. `view` runs in an AppContainer without any permission: files of the person on a disk with rights (NTFS), connections and ports of its own are refused, but not the socket that it was given. It gets only its two pipes and five values of the environment, and has no windows of others. It cannot read what was copied, but on Windows 11 it can delete it. Both ends are in a job that allows no second program. `show` has no other fence | open a file from inside. macOS: each end tries files, programs, who else runs, TCP, the socket of the service and helpers of macOS, and the view also the mouse and a picture of the screen |

**What a fence does not do:** it is for what the program does itself. On GNOME and KDE the line to the desktop lies in another process, which never reads anything of the other computer. On X11 every program can read all keys and type, also this one, and it can send what it reads through its open socket. On macOS the end that is seen counts as a part of Weave, so macOS asks for the screen once, for Weave. That holds after an update with the same certificate, and no longer with another one (tried with the disk image and a certificate made for it). **Condition before the app for the Mac contains `deskweave-media`:** that end gets an entry of its own in System Settings, or the owner decides that it needs none. The fence of macOS can tell ports apart but not addresses, so it does not limit where UDP goes. **The local network on macOS 15 and newer:** `deskweave-media` gets a question of its own ("Weave Screen"), the first time that a picture is to go or to come, although Weave was allowed before. Tried with programs of our own: that does not change with the socket of the service, with the same name inside, or when it is started through the link. After "Allow" it goes on within 2 s and is not asked again. Whoever needs longer than the 10 s of the connection reads what to do, if one of the two is a Mac, and tries again. `docs/install.md` names it as soon as the app for the Mac contains the program. Tried on macOS 15 and 26, not on 13 and 14.

On Windows `view` can still take a picture of the screen, read some settings of the person, and use a disk without rights of its own, like a stick
with FAT. The socket that it was given is not bound to one address: connecting it first was tried and limits nothing. `show` can do what the person
can. It starts no program itself, but it can ask Windows to start one.

**When a view counts as hidden** (S6):

| The view is | Wayland | X11 | macOS | Windows |
|---|---|---|---|---|
| minimised | yes; on KDE as if it were covered | yes | yes | yes |
| covered completely | it goes on slowly, and after ten minutes yes; on KDE it stands still until it is seen again, and does not end | without a compositor yes, with one it goes on | yes | it goes on |
| on another workspace | yes | not tried | not tried | not tried |
| covered, but a bit is seen | it goes on | it goes on | it goes on | it goes on |
| behind a display that is off, without a lock | GNOME: it goes on. sway: as if it were covered | not tried | not tried | not tried |

On Wayland `winit` says none of it, so there are two signs:
1. A desktop names the displays that the view is on. Named one before, and none now: the view is hidden, also if a drawing is still answered. It ends 30 to 34 s after
somebody has hidden it (GNOME 46 and 51, 48 times); one that stands still and is not in use can take up to 40 s. While it is on none we look once a second whether it is back, and then the time starts anew.
2. In every other case the answers decide: a desktop answers a drawing when it shows it. At rest one dot is shown again every 10 s to ask. No answer is only a doubt: the view may be
covered for a moment, or the answer was lost, and whoever comes back would find a picture that stands still. So after 3 s without one the view draws by itself, once a second as long as
something is new. The other end never has more than two pictures that are not drawn, so all of it gets as slow, without a word about it. The next answer brings the full speed back. If a desktop never
gave another one, a view that is seen would stay slow and end like a covered one: no desktop here does that.
Whoever was on no display for a moment and comes back under an app draws by itself after 3 s, too. Only after ten minutes without any answer the view is hidden, and it ends 30 s later. A desktop that names no display at all is treated like this, too. KDE Plasma 6.8 does not say that a view is
minimised, so there that is the same. For a covered one it answers, but keeps the memory of the last pictures, and `softbuffer` waits for that: nothing is drawn until the view is seen again.

Until then no picture leaves, but once a second `show` reads what its desktop tells. On Windows this copies what is new into its own memory. An X server keeps each move of the mouse
until it is read, and so it also shows that a display is gone. With the portal of GNOME and KDE `show` only looks whether it is over: to ask for news would have them draw for nobody.

What cannot be prevented stands in the wiki: a photo of the screen, and that on X11 no window can keep itself out of the picture.

## What is special on each system

| System | Capture | What a person meets |
|---|---|---|
| X11, sway, labwc | nothing to ask | Only our own question and sign |
| GNOME, KDE | portal; `persist_mode` 2 with the newest token only for "Always" | The desktop asks once more: with "Once" each time, with "Always" the first time |
| macOS 14 and later, "Once" | the chooser of macOS (`SCContentSharingPicker`) | Our question, because only that one names who asks. Then macOS lets the person choose the screen. No permission |
| macOS 13, and "Always" on every macOS | the permission "Screen & System Audio Recording" | Once a way through System Settings, and about every 30 days macOS asks again. The app says so before "Always" is chosen. It belongs to Weave and stays after an update, as the certificate stays the same |
| Windows 11 | Windows.Graphics.Capture, through memory, with the crate `windows` in the version of the app | A yellow border around the shared screen. We leave it on: one more honest sign, and not in the picture |
| Windows 10, and 11 before 24H2 | The same. But there the picture comes about 50 times a second though nothing changed, and nobody says what did. So the older way (Desktop Duplication) is asked only for that: its pictures are not used. Windows gives it only on the graphics card that the display is connected to, so the pictures are made on that one, also for a second display. A display that stands upside down has it, too. Turned by a quarter, one on Windows Server 2022 gave no reports. Where it cannot be had, everything is compared, which needs more of the processor. The same while large parts change all the time, as it would make fewer pictures then. At the beginning everything is compared, too, until it is known that Windows sends pictures by itself: only then a report that comes late does no harm. If it stops doing so later, a change that is told late waits for the next picture. No machine of CI sends pictures by itself, so each change of this rule needs a run on Windows Server 2022 by hand. It takes one of the few places that Windows gives for this (four, if nobody changed it): another program that records the screen in the older way could be refused. If Weave is the one that is refused, the look goes on, and the older way is used as soon as a place is free. The fence (S14) does not keep it away. Where the graphics card draws the pointer itself, only a report of its own says where it is; this part is not tried, as the machines of the tests have no such card | The same. Seen on Windows Server 2022, and used on one Windows 10 22H2, but not yet with the older way beside it |

- **Windows goes on filming the desktop behind the lock** and behind the question for administrator rights. So we end it ourselves: at the notification of the
  session, and after a look at the desktop in front before each picture leaves. `deskweave-media` does that itself.
  Locked, another person, Remote Desktop connected or disconnected, logged out, asleep, another desktop in front: each of them ends it for good. A dark display does not.
- **Windows: what does not end it.** Another size or scale, a new start of what draws the desktop, HDR on or off, a second display that comes or goes: the capture begins anew by itself.
  It stays with the monitor for which somebody has said yes, and never goes to another one by itself. If this monitor is gone for about 4 s, the capture ends.
  So it can end, too, when the displays change between "duplicate" and "extend".
- **Windows with HDR:** the picture is taken with the usual 8 bits for each colour, and Windows itself makes them. The slider for the brightness of ordinary colours
  changes nothing in the picture. How very bright colours look on a real HDR display is still to be seen by a person.
- **Windows: libraries.** Windows looks for those of `deskweave-media` only in its own folder. The tests start it in a folder full of wrong ones.
- **GNOME and KDE** (11d, tried without a real screen on GNOME 46.2 and 51.2 and on KDE Plasma 6.8):
  - We ask the portal for one display, and for the pointer beside the picture. On older GNOME (before 51) the desktop draws the pointer into the picture. The pictures come from PipeWire, whose library is loaded at run time through
    14 functions of our own. The crate `pipewire` needs its headers and libclang to build, and every program linked with it needs the library to start.
  - A picture lies in memory that the desktop shares with us, and is compared there without a copy. We do not take pictures that stay on the graphics card
    (DMA-BUF): we need each point in memory anyway, and both desktops then offer shared memory by themselves. With a small Intel graphics card GNOME needed 9 % of a core for 30 pictures
    a second of 1920 x 1080, and 2 % without us.
  - **Nobody fetches a picture for a second: the desktop is told to stop drawing for us**, until somebody looks again. Its sign goes when the session ends, in less than 0.1 s, also when the program was killed. GNOME
    shows its sign for at least 5 s from the beginning, so after a very short look it stays up to 4.8 s longer. No program can change that.
  - **A picture can be lost on its way through PipeWire, and nobody says so.** The order of the buffers tells which one will be lost. Then the desktop is told to stop for a moment and to draw all of the screen again, at most
    twice until something new comes. So also the last change before a long rest is seen.
    That happens where whoever looks keeps a picture so long that the desktop needs its buffer again. So for the next 60 s whoever looks gets a copy of each picture, and the buffer goes back at once. Otherwise the
    panel of KDE, which takes its sign away and shows it again each time, would be the next reason to do so. The copy costs 8 MB and 1 to 2 ms for each picture at 1920x1080, 33 MB and 3 ms at 4K, and only for somebody
    who was slow. For 11e, by the code and never seen: if a change is lost, and
    another one in the same way just while whoever looks works with the second answer, that one stays unseen until something changes again.
  - The person can stop it at the sign of the desktop. That is our own Stop. It is told apart from a display that goes and from a portal or PipeWire that ends, which take nothing away.
  - **On GNOME a display that goes dark by itself ends the session**, because GNOME locks at that moment. On KDE it does not.
  - On GNOME every change of the displays ends it, another scale too, because the picture could be of something else then. A can press again at once. KDE says nothing about a change: another scale
    counts from the next session on, and a display that gets another size meanwhile, or is turned by 90 degrees, looks squeezed until then, because KDE keeps the first size of the picture. That is for 11e. One that is turned from the beginning we refuse, and say why.
  - **They show one screen, the one picked in the desktop's own question, and have no button.** Tried on 31 December 2026 (GNOME 46 and 51, KDE Plasma 6.8): with several screens saved, the desktop asks again as soon as one of
    them is gone, so "Always" would ask a laptop each time that it leaves its desk.
  - Both see a lock within 0.03 s. While GNOME moves its curtain, up to 0.3 s, pictures still come, but only of the curtain. While it is locked nobody can begin, also not with "Always".
- **macOS goes on filming behind its lock, too, and lets a capture begin there.** So we look at the session before a picture leaves, and twice a second when none comes: some 10 to 20 s after the last change
  macOS says nothing at all. That is no sign that something is broken. When the permission is taken away macOS lets a capture that runs go on as well: we ask it again each time it says that a permission changed.
- **On a Mac with a dark display nobody can say whether it is locked.** macOS says "locked" each time, up to 40 ms before the dark, also when it wants the password only minutes later. So from the first "locked" or
  dark on nothing leaves, also not the rest of a picture that is half out. The view says that the screen is off, as on the other systems. When it is light again the lock is asked first: "not locked" comes within
  0.15 s, and then the capture begins again without a new question. What is still locked after 2 s ends. Without a dark display a lock counts after 0.3 s. Nobody can begin in the dark.
- Two things follow from that. A Mac that is locked in the dark keeps the session, without a picture, until it is light. And who unlocks it within these 2 s, with a finger or a watch, goes on being seen without a new
  question: the person is there, and the sign of macOS stands in the menu bar.
- **On a Mac one start of a capture in some thousand goes wrong** (13 of 54,993 on macOS 26, Intel). macOS says from the beginning on that nothing has changed, and makes the first picture only after 14 to 17 s, or not within 23 s. After 5 s
  without a first picture Weave begins again, which takes 0.1 s, but only once: a Mac that is only slow has to get there, too. Without any picture the service ends it after 15 s.
- macOS tells the end of its own program for this only to the main thread of ours, and only while that listens. So the session has a thread of its own there.
- To try on the first real Mac: whether each change comes when nothing moved for 10 s before it, as with slides. On the display of a rented Mac, a virtual one, macOS sometimes reported only every second change; on
  displays that a test makes it never missed one. The remedy would be a whole picture each second while nothing comes. It is not built, as it would cost every Mac power: it is needed only if a real Mac misses a
  change, too.
- What macOS stopped never begins anew by itself, but after the dark: else a "Stop" in its own sign could be undone.
- Colours on macOS are asked for in sRGB: what a page or a program meant, and not what this display needs for it. On a display with the profile sRGB each pixel is exact, on another one each colour is right to
  one or two steps of 256.
- **macOS already films while its second question is still open.** No picture leaves before it is answered; where no answer can be seen, the sign is there and says who looks.
- The tests cannot reach: the way through System Settings, Retina, two real screens, a real graphics card and what happens when Windows loses it, HDR, the lock on Windows 11, macOS 13 and 27. The owner tries what they have; the rest is
  named as not tried.

## Switches

- Cargo feature `screen`. **Not in `full` until 11g is done and 11e has met its conditions for losses and for the mouse**, so no release has half of it, and until then the installers do not contain `deskweave-media`. CI builds and tests it from 11a on.
  **Nor before the question says that all screens are seen** (11h, done): "It sees everything on every screen here". An "Always" from before that would have been for one screen.
- Two rights for each device, **off as all others**: `screen-look` (it may ask to see this screen) and `screen-show` (this computer may ask to see its screen). The administrator can lock both.
- "Always" is a mark beside the right, never set by default. It is saved without a new link, because a changed right closes the link, and with it the session just allowed.
- **The last look** is one time for each computer: when it began, in seconds, as `lastLook` in the file of its rights. It is written once for each look, when it
  begins to send: the first picture, or that the screen is off. A question that nobody answered is none. Its length, `lastLookFor` in seconds, is written once, too: when the
  program that sends is gone. It is measured on a clock that nobody can set. After a crash there is none, and the line says only when it began. The next one takes its place, whatever the clock says. It goes with the pair, stays when the right or "Always" goes, and is sent to nobody. A
  build without `screen` keeps the start.
  Days are those of the calendar here: today, yesterday, the name of the day up to 6 days back, then the date. Both times stand there, "from 10:38 to 10:52", or one if they are the same minute.
  Over midnight each has its day: "from yesterday at 23:50 to today at 00:20". A time that lies ahead, from a clock that was wrong, is shown as a date and never
  hidden. Without a time zone: "3 hours ago". The words are made when the page is drawn, so they need no timer; a page that nobody touches can say "today" for a while after midnight.
  If the other computer ends the pair and had looked at this screen, a note stays: name, start, length and the other looks, as `trusted/<ID>.gone`, for each computer one. The app says
  "The MacBook removed this computer. It last looked at your screen today from 10:38 to 10:52." until somebody presses OK, which deletes the file. It stands on Your desk and where the app opens when nobody is paired. What is wrong now goes first, and so does a pair that is being made; then the note is there again. It stays when the same computer pairs again, and gives it no right. Whoever is forgotten here leaves none.
  **The other looks** are counted beside it, as `looks`: for each day when its first look began, and how many there were, the last one too. It is written with the
  start, so nothing is written more often. The days are those of UTC there, and those of the calendar here in the words. At most 31 days on which it looked are kept:
  a look on one more day takes the oldest away, and "since" moves with it. How long ago they are does not matter, nor how many there are on a day. A day whose clock was
  set back is still there once. A start before 2026 is from a clock that was not set: it counts, and the line has no "since" then. A file without them begins with the last
  look. The note has them, too, with those of a note that nobody has read yet; a new pair begins with none.
  This time and the one in the sign are written as the person here writes times: `LC_TIME` on Linux, the settings of Windows and of macOS.

## Budgets

"Now" is from before the first step. On 30 December 2026 the service without `screen` had 4.39 / 2.68 / 2.66 MB, and the app, with 11a in it, 9.04 / 5.35 / 5.42 MB.

| | Now | With `screen` |
|---|---|---|
| Service, Linux / Windows / Mac | 4.27 / 2.60 / 2.57 MB | the goal is + 0.1 MB; with the sign of S5, on Linux, `screen` costs 102,552 bytes (4,488,120 instead of 4,385,568); the limit is set after 11a and again after 11b. Memory the same |
| App, Linux / Windows / Mac | 9.65 / 6.01 / 6.03 MB | the goal was + 0.15 MB; measured after 11a: + 0.20 / 0.17 / 0.17 MB |
| `deskweave-media` on disk | 3.13 MB on Linux with X11, sway and labwc | at most 3.75 MB on Linux: GNOME and KDE need about 0.5 MB more, for the messages of the session bus (`zbus`), the portal and PipeWire. Code of our own for the bus would save about 0.2 MB, and would be 400 lines that read what other programs send. About 1.7 MB more in each download. On a Mac 1.69 MB (Intel) and 1.51 MB (Apple silicon) with the capture and the view; at most 1.7 MB for each. The disk image grows by 0.73 MB for each kind of processor, at most by 0.8 (`scripts/mac-app.sh`), which counts only when this program is in it. The limit of the Windows installer is 3,500,000 bytes. With this program and `screen` it had 4,025,606 before the whole app became smaller, so it is measured again before it contains them |
| Its memory, 1920 x 1080 | | 40 MB of its own at each end. Capture and coder on X11 need 19 of them, on macOS 12. A view that makes the picture larger itself, on Linux and Windows, keeps it a second time in that size: 28 MB more for 3584 x 2016, 14 for 2560 x 1440. On a Mac the system does it, and the view needs less than one that shows the picture dot for dot on such a screen |
| Its processor time at B, 30 pictures a second at 1920 x 1080 | | X11, capture and tiles together, of one core: typing 2 %, scrolling 20 %, moving a window 25 %, a video of 800 x 600 25 %. Measured with our profile: 0.7, about 19, 21 and 20 %, on a fast core. Sending and encrypting comes on top. On sway and labwc the same: typing at most 0.8, scrolling at most 21 %, 19 MB of memory. On GNOME 46: typing 6 %, scrolling 25 %, at rest nothing, and GNOME itself needs 9 and 10 % more for it. Windows Server 2025 without a graphics card, on five machines: typing 0.3 to 3.7 %, scrolling 19 to 32 %, moving a window 11 to 22 %, only the mouse 0.3 to 1.6 %, 20 MB of its own memory and 55 with the libraries of Windows. macOS on a rented Intel Mac without a graphics card: typing 5, scrolling 29, moving a window 23 %. `lz4_flex` is built for speed, not for size |
| At rest while somebody looks | | one small packet every second |

A build without the feature stays as small as today.

## Steps

**On 30 December 2026** the code of these is in `main`: 11a, 11b, 11c, 11d; much of 11e; the picture of 11f, with lock and dark display; capture, lock and fence of 11g. **Open:** the conditions of 11e, 11f2,
the second half of 11g (`full` and the installers), 11h, 11i and 11j. That code is in `main` does not say that all under "Done when" was shown. The end of a look when the computer that looks is locked (S8) is in `main`, too;
its pull request (#261) has the number 11h, but it is not the 11h of this table.

| Step | What | Done when |
|---|---|---|
| **11a** | Linux, macOS, Windows, all of the service and the app: rights, packets, question, "always", sign, Stop, all sentences, the words as pictures, and the service's side of the line. Without `deskweave-media` the yes ends with `nothing_to_show` | S1 to S5, S7 and S9 have tests with a made-up program behind the line, also with the app closed and without an icon. S3 for questions of the desktop: when 11d comes together with it, and 11f2 |
| **11b** | All three: `crates/deskweave-media`, and one new file in the service that starts it and hands the socket over (tried first). Keys, QUIC, every end, the view with its bar, a made-up picture. No other file of the service until 11a is in | S7, S10, S13, and the rule for sending on a slow way. An hour of running without a standstill |
| **11c** | Linux: X11 (DAMAGE, MIT-SHM), sway and labwc (`ext-image-copy-capture`, else `wlr-screencopy`). Tiles, the rule for sending, pointer, fence | A pattern of one-pixel lines arrives exactly. S8, S14. With 5 % loss and with bursts no change comes later than 1 s while somebody types or scrolls, and 1.5 s if the whole screen is new. The mouse of Weave is not slower while a window moves in the view |
| **11d** | GNOME and KDE: portal, its token, PipeWire loaded at run time | The desktop asks as often as the table says. Its sign goes when nobody looks |
| **11e** | Fit to the view, scaled screens, full screen, change of size; busy tiles at half size, fewer pictures on a slow way or computer, and the sentence why | 125 %, 150 %, 200 %, a large screen on a small laptop; 5 Mbit/s stays usable. On the line of the hour run (`limit 200`, see the reserve) no more than 1 packet in 17 is lost, the wobbling Wi-Fi keeps about its 29 pictures in 10 s, and the mouse of Weave stays quick beside a picture that scrolls on such a line |
| **11f** | macOS: the picture, with the permission or the chooser; lock, dark display | S8 |
| **11f2** | macOS, directly after 11f: the fence, the bundle, the chooser for "Once" in a session, and no capture while nobody looks (S6). **`screen` goes into no package for the Mac before this** | S3 while macOS asks; S14; the permission survives an update |
| **11g** | Windows: capture, lock, fence. Then, and only when 11e has met its conditions for losses and for the mouse, `screen` comes into `full` and `deskweave-media` into the installers | A lock and another desktop in front end the picture within 1 s |
| **11h** | Choosing one of several displays, also rotated ones and those left of zero. First X11 and all between the two ends, then sway, Hyprland and labwc, then Windows and macOS. Not GNOME and KDE | Done on X11, sway, Hyprland and labwc, there without turned ones, and on Windows and macOS: the next screen comes within 1 s though nothing moves on it, one that is gone is passed over, and the sign says "MacBook sees all 3 screens" |
| **11i** | The graphics card for large moving parts | A film on the whole screen, both have it |
| **11j** | Using the other computer from here: a plan of its own | |

Each step is a pull request or two, reviewed for all four roles. 11a and 11b also change `docs/protocol.md` and `docs/features.md`. After 11c and 11g the owner tries it on real computers; after 11c with packages for trying from CI, which have `screen` in them.
