# What is new in Weave

## Next

**Connecting two computers with a number**

- Two computers with Weave now pair with a number of four digits: one shows it, and you type it on the other. That is both the
  question and the yes. The number never goes over the network: a check (CPace) tells both sides only whether it was the
  same, so somebody in between learns nothing from it. It is in the app, and in the command: `deskweave number` on both computers.
- After three wrong numbers no number is shown until you ask for a new one, and then for 10 minutes each new one is good for
  one try only.
- "Not this one" by mistake can be undone: the page says which computer was left out, and "Show … again" or its address brings it
  back. Before, the two did not find each other until the app was closed, and nothing said why.
- Between two computers with Weave the old way with an 8-character code is closed. Phones and older programs still pair that
  way, with `deskweave accept <code>`.
- Right after two computers were connected with the number, one of them can choose for both what they share. It works for 10
  minutes. Your desktop or your Mac asks its own questions only when you go on from the page about them.
  On a Mac you may also switch Weave on in the System Settings yourself: while that page is open, it goes on then.

- The app has new pages for all of this, from the number to the first time that the mouse goes over and back. Each computer
  is a ribbon in its colour, and what you share weaves the two together. The computer in front of you is always on the left.
- On a Mac and on Windows the app starts the service only after a page that says what the system is about to ask.
- "Your desk" says at the bottom what is still missing, one thing at a time, and offers a computer that looks for this one.
- If the two say something else about the side where the other one stands, "Choose the side" ends that, on whichever of the two you press it. Only where a third computer stands already you have to choose another side.
- Where the page asks for the side, a side that a third computer has on the other one is grey, and a line says so. So the question
  stays on the computer where it came first. A choice that the other one cannot take counts no more: the next one counts, on whichever
  of the two you make it. And nothing moves by itself later, when a side gets free.
- The pages say with small pictures what is shared with the other computer already. A picture says its word when the mouse is on it.
- The word of a small picture stands below it, stays there when the mouse moves, and covers nothing beside it. So it is for all pictures of the app.
- Where your system is set to show no animations, the new pages show everything at once.
- No pop-up asks any more whether a device may connect. The app only offers a computer that looks for another one at "+".
  **A phone is connected with the command only for now:** `deskweave devices` shows its code, and `deskweave accept <code>`
  says yes.

**Clipboard**

- The clipboard can go only one way, for each device: `deskweave deny <device> clipboard-receive` keeps out what is copied there,
  `clipboard-send` keeps here what you copy. The word `clipboard` still means both ways, and what you allowed stays as it was.

**When a computer comes back**

- A computer that comes only for a moment again and again, for example a laptop with its lid closed, is announced only the first time. After such a short
  visit, Weave says "connected" once it has stayed for three minutes.
- Two Weaves on one computer find each other again at once after a new start.

**In the app**

- The app is clearer about what it knows. For example, when something could not be saved, it says whether it was done all the same.
- The map says below a computer why the mouse or your files did not get there, for example "An app blocked it", and "Disconnected" when it is away.
- If the settings cannot be read, the line about it names the file to the end, also in a narrow app.
- The names of the keys that stop the control of a computer, such as Control+Option+Command+Esc, do not break in the middle of a word any more.
- Next to closing there are now buttons to minimize and to maximize: on Windows, on KDE, Xfce and other Linux desktops with X11, and on smaller
  Wayland desktops. A double click on the free part of the line at the top makes the app as large as the screen, and one more leads back. On niri
  there is only the one for maximizing. On Windows 11 the buttons are those of Windows itself, with its menu for placing an app. On a Mac they are the
  three round ones of macOS, and a double click does what its settings say. On GNOME they are those that you have set there, such as with GNOME
  Tweaks, on the side where you want them, and the double click follows GNOME, too. Without a setting GNOME has only closing. On KDE with Wayland
  the app has the title bar of KDE, with the buttons that you have set there. Sway, i3 and Hyprland keep only closing, because they do neither.
- On macOS 26 the three round buttons can also be seen on a dark page while another program is in front.
- On Linux the app is 640 KB smaller and needs about 0.9 MB less memory. When you switch your desktop between light and dark while its portal
  starts again, the app follows as soon as the portal is back.
- On Linux the app is another 860 KB smaller. On GNOME with Wayland it starts no small programs of the desktop any more when it opens, and it is there
  sooner: in our trial its first picture came after 38 ms instead of 71.
- On Linux with X11 the app is drawn again at once when it comes back from minimized. Before, it could show its old picture.
- You can change the scale of a display while the app is open: on Linux with X11 and on Windows it keeps its size for the eye, also
  when it is minimized or as large as the screen.

**On a Mac**

- While you control another computer and an app comes to the front on the Mac, the Mac's pointer is hidden again when you move the mouse. Before, it
  stood still in the middle of the screen until you came back.
- When a Mac stands still for a moment while you control it from another computer, a click still lands where you moved the pointer. It could
  land where the pointer was before.
- When macOS asks whether Weave may use your Downloads folder, it says why: Weave saves the files you receive, and reads those you
  send. The same for the desktop, your documents and other drives.
- Where Weave asks you to allow it in the System Settings, it also says what to do when it is missing in the list, or when its switch
  is on and does nothing.
- `scripts/mac-app.sh` takes the permissions of an older build away, so that no old switch stays in the System Settings that does nothing.
- The download is 6.9 MB instead of 8.4.
- The icon in the menu bar needs less memory: on a Mac with Apple silicon and macOS 26 about 7 MB of its own instead of 10.
- The app needs much less of the processor while something moves in it. On a Mac with Intel it is about 15 ms for each picture of a moving ribbon
  instead of 48, and 33 instead of 65 while a page changes. In a large app it is 34 instead of 129. Before, each small change drew and converted
  all of the app.

**Weave has moved**

- The project is now at [github.com/withweave/weave](https://github.com/withweave/weave). Old links still lead there. Your settings, your devices and the
  command `deskweave` stay as they are.
- **On a Mac, before this update:** if Weave starts when you log in, turn that off in the old version, and on again in the new one. The app has a new ID,
  and the new version does not know the old entry. Already updated? Then delete `~/Library/LaunchAgents/io.github.henildevs.deskweave.plist`. If you
  build Weave yourself, move the old app to the Trash first.
- **On a Mac, after this update:** if you share the mouse and keyboard, macOS has to allow the app anew. In System Settings, "Privacy & Security",
  "Accessibility", take Weave out of the list with "-", then turn sharing on again in Weave. If macOS asks whether Weave may find devices in the local
  network, allow it: without that Weave finds nobody.

**Files**

- When sending ends early and nobody can say whether a file is there, the app says "It may be missing", and the pop-up
  "Not sure if 1 file arrived".
- The map shows files that wait or did not all arrive below their computer: "Disconnected", "Not finished" or "Stopped", with
  how many are there. "Stop", "Send the rest" or "Send again" is on its screen. The reason is on its page.
- While files are on their way, the picture of the screen where they arrive comes back from the left. An arrow is on both screens.
  Below it stands how many are not there yet, and the time: "3 files, 2 min left".
  If they come from another computer, only the time stands there. From 60 seconds on it is told in minutes.
- While files are on their way or wait, the settings say below "Turn off for now" and "Quit" that they stop then.
- What has just come is told below your own computer, where it is now: "3 files in Downloads", with "Show" on its screen.
  It still stands below the computer it came from if yours has something else to say.
- What you sent is told there for ten seconds: "3 files arrived" with a tick, or "3 files sent" if the other device does not
  say whether it has them.

**On a weak Wi-Fi**

- Keys, clicks and the wheel on another computer come late far less often when the Wi-Fi loses something. Before, a lost key could take
  a quarter of a second and more. Only when the Wi-Fi is gone for a moment do they still wait.
- When the connection to a computer that you control is gone for about 2 seconds, you are back on your own computer. What you typed or clicked in
  that visit meanwhile is dropped now, not typed later.

**Seeing the screen of another computer** (not in the finished programs yet, only in a build with `--features screen`)

- While a computer is asked whether you may see its screen, the map shows an eye and "Waits for an answer" on it.
- "You are looking at ..." stands in the app once there is a picture. Before, it could come for a moment although the other
  computer then had nothing to show.
- In full screen the picture fills the screen, also when the other computer has fewer dots, as with a Mac with a fine screen that
  looks at one with 1920 x 1080. Before, it stood in the middle and was half as wide. In a view that you make larger it grows with it.
- Looking at another computer from a Mac takes far less of the processor, most of all while only the mouse moves.
- While you scroll on a computer with a large display, its picture is ready sooner, and that computer works less for it.
- On Windows 10, and on Windows 11 before 24H2, a computer works far less while somebody looks at a screen that is connected to
  another graphics card than the main one.
- When a screen is unplugged on Windows just as you go to another one, you see one that is still there.
  Before, the picture could end.
- If the scale of the display changes on Windows, the view keeps its size, also when it is minimized or as large as the screen.
- The line that says when another computer last looked at your screen also says how many other looks there were, and since when,
  but not how long they took: "today from 14:02 to 14:03, and 2 more times since 28 December".

**Smaller**

- The app is about a tenth smaller: on Linux 9.0 MB instead of 9.9, on Windows 5.3 instead of 6.2, on a Mac 5.4 instead of 6.2. A part that reads
  picture files, and that it never used, is gone. Nothing looks different.
- The programs contain nothing any more that only tests need.

**After a lock on GNOME or KDE**

- When a computer with a scaled screen comes in again right after a lock, the push at the edge that brings its pointer home is as short as always. Before,
  it was longer, for example twice as long with a screen at 200 %.

**On sway, labwc and the like**

- "Start by itself" was on in the settings on Hyprland, sway and niri, but there often nothing started Weave when you logged in: these desktops need a line in
  their own settings. The app now says so below the switch, and copies the line for you. Nothing is said where Weave starts anyway, for example with
  `uwsm` or `niri-session`. The line can stay: while the switch is off, it starts nothing.
- What you drag quickly from an edge that leads to another computer is taken where you pressed the button, also when Weave hears of it late because this computer is busy.
- When this computer is busy, a quick double click at such an edge now hardly ever leaves a list open that it should have closed again.
- On Hyprland, clicks and the wheel at an edge that leads to another computer reach the program there. It gets a click when you let go, and what you drag from there comes in one jump.
- On Hyprland you can type at once after unlocking, also when the mouse rests at the edge.

**On GNOME**

- A click right after the pointer touched an edge that leads to another computer could land at the top of the screen instead, and open the menu there. It
  happened mostly when the computer was busy, and was seen with GNOME 51. Now the pointer stays where you have it.

**On Windows**

- While your mouse moves the pointer of another computer, a program here may move the pointer, too. Then the pointer over there often stopped for a
  moment, or jumped. Now that is much rarer: in our trials 45 of 1,107 such moves made it jump, before it was 297.

## 0.3.1

**When a computer comes back**

- In some networks it took much longer than usual until two computers that had lost each other were connected again. Now it takes a second or two there,
  too.

**On Linux with X11**

- While the display of a computer stands still, your other devices and your files there go on at once. Before, everything waited for up to 5 seconds. And a
  picture that came meanwhile and got lost can be sent again.

**On sway and labwc**

- Two mouse buttons pressed at the same moment at an edge that leads to another computer both work. Before, on sway neither arrived, or one stayed
  pressed until the next click.

**On a Mac**

- A key that you press or let go in the very moment when the pointer comes home is not lost any more. Before, that happened now and then.

**On Windows**

- Weave loads libraries only from Windows' own folder.

## 0.3.0

**The same keys on a Mac and a PC**

- Command+C copies on a PC, too, when you type there from a Mac, and Ctrl+C on a Mac from a PC. The switch for it is now on the page of each computer, and the
  app offers it once, at the end of connecting. It is off until you want it. If you had "Swap Ctrl and Super" on, it stays on for each computer that you
  have now. In a terminal: `deskweave allow <device> swap-control` in place of `deskweave kvm swap-control on`.
- For this, paired computers tell each other whether they are a Mac. Others in the network do not hear it.

**When a computer comes back**

- After sleep, a break of the Wi-Fi, another address or a restart of the router, your computers find each other again within a few seconds. Before, it could
  take more than a minute, and with a new address it always did.
- After you change what a computer may do, it is there again within a few seconds, also behind a firewall. Before, the two could stay apart if the other one
  was busy just then.
- When one of your computers is missing, Weave looks for it as soon as you open the app, copy something, or send it a file. On a Mac, copying
  does that only while another device is connected.
- After a break that neither computer noticed, they find each other within 2 minutes, or within 10 if it took longer than half an hour. Before, they
  mostly stayed apart.
- The pen for the name and the colour of a computer is there also while that computer is not connected, or while Weave is turned off for now.
- The page of a computer that is not here says "It connects by itself when Weave runs there", as it may be on without Weave.

**Files say when they are there**

- On Linux and Windows a short message says when files have come, from a computer or a phone: "3 files are in Downloads". On Linux it has "Show in folder", on
  Windows a press on it opens the app. Before, only files that you dragged over the edge of a Linux computer had one. It also comes when files did not arrive
  or were not sent, with the reason, also for those from the menu of the file manager. While the app is in front it stays away, and it never names a file, as
  it can stand on a locked screen.
- The map says it, too, on every system: "3 files arrived" stands for ten seconds below the computer they came from, where their progress was. Before,
  only the page of that device showed them.
- A sender that stops in the middle no longer counts as if all had arrived. On every system the app says it, and on Linux and Windows the message, too: "2 of
  5 files arrived", how many have not come, and why.
- A program that sends fifty files one after the other gives one message at the end, not fifty.
- A sent file counts only when the other computer has saved it. Before, it counted as soon as it was on its way, also when the disk over there was full.
  Both computers need this version for that. Weave says "Arrived" only then, and "Sent" to a phone or an older version, which do not say whether they
  saved a file.
- If that folder is not there any more, "Show in folder" says so.
- A folder also arrives when a file in it is only in a cloud drive and takes minutes to fetch. Before, the other computer gave up after 30 seconds, and the
  folder was missing. Only the computer that sends needs this version for that.
- The page of a device names the folder where files from it are saved, and "Open" shows what is in it. This is there while the list of files from it is empty:
  the list begins anew with each start of Weave. Before, the page said nothing then.
- When a computer goes in the middle of a file, you hear first that the file did not arrive, and then that the computer is not here any more. Before, it was
  often the other way round.
- When the connection breaks off, for example because a laptop was closed, the missing files go on by themselves once the other computer is back, for up
  to 24 hours. Before, they had to be sent again. What was stopped on one of the two does not go on, and neither does a file that has changed meanwhile. Both
  computers need this version, and the sending one must not be restarted.
  While the app is not in front, a message says so once on Linux and Windows: "3 files wait for Desk". Another one says when they have arrived.

**Between screens that show things in different sizes**

- The pointer goes as far on the other computer as at home, also if one of the two is set to 150 % or 200 %. Before, it went up to twice as far or
  half as far with Windows, with X11 and with GNOME 46. Both computers need this version for that. With an older one everything stays as it was.

**At the edge of the screen**

- On Linux: if you closed the question whether Weave may capture the input, or said no, a message says why the mouse stays, at most once after each start of
  Weave. It says that a click helps. That, or the line "The mouse stays here. Ask again" in the menu of the icon, brings the question back. Before, only the
  open app said it.
- On Linux: the icon of Weave stands beside all its messages. Before, GNOME showed a grey sign there. A click on a message that has nothing of its own to
  do opens Weave with GNOME.
- In the top corners of a screen, where the button lies that closes a program, the pointer goes over less easily by accident: there a push has to last 0.4
  seconds instead of 0.15.
- With GNOME 46 (Ubuntu 24.04), when a screen is unplugged while your pointer is on another computer, the question whether Weave may capture the input comes
  about ten seconds after you move the mouse again, and not at once. The same after GNOME's own keys that end the capture (Super+Shift+Escape).
- On GNOME 46 Weave no longer keeps a connection to the desktop for each time that you locked the screen.

**When you type on another computer**

- Right Alt pressed alone arrives there, so it works as Compose key, or to change the layout. It arrives with the next key, or after 0.4 seconds. Twice
  quickly still brings the pointer back. Before, it never arrived alone.
- When you hold AltGr while the pointer goes over the edge, it counts for the next key: AltGr+Q gives @ on a German keyboard. Before, it gave q. With
  GNOME, sway, labwc and KDE Plasma 5.27 you still have to press it again there.

**Connecting two computers**

- Connecting no longer stays at "Waiting for you" when the other computer had answered a moment before.
- If only the other computer knows where the two stand, the page of that computer says so here and offers to put it there. Before, your mouse could not go
  over, and nothing said why. This is so for computers that you placed on one side only, before 0.2.3.
- After you move a computer, the app no longer says for a moment that the two do not agree.

**When your mouse is at a computer with sway, labwc, KDE Plasma 5.27 or a similar desktop**

- The pointer goes over the edge at the height where you push it. Before, it always arrived in the middle.
- On older versions of sway (1.9, as in Ubuntu 24.04) the pointer comes home every time. Before, it often did not, and what you typed for the
  other computer went to the program here.
- When the screen is locked while your pointer is at the other computer, the mouse and the keyboard are here again, and the other computer knows it.
- What you move while you hold a mouse button stays here.
- You can click, scroll and drag at an edge that leads to another computer, such as a scroll bar there. Before, nothing of that arrived.
- When another app keeps the keyboard for itself, such as an open menu, the pointer comes back, and Weave says why.
- On KDE Plasma 5.27, what you type reaches your program again after a click at such an edge, and after you unlock the screen. Before, it was lost until you
  clicked into the program.

**On Linux with X11**

- A display that stands still holds up Weave for a few seconds only. Then your other devices go on, and this computer can be controlled again when the
  display is back. If the display is slow while you log in, Weave does not wait for it, and copy and paste begins when it answers.
- A window that you drag from another computer is let go when you let go of the button. With some window managers it was not, because they stop all other
  programs during a drag.

**Smaller**

- The service of Weave, the part that always runs, is an eighth smaller on Linux (4.3 MB instead of 4.9), and a twentieth on Windows and on a Mac. Nothing is
  missing.

## 0.2.3

**The sign for sharing, and the questions of your desktop**

- With GNOME and KDE, Weave uses the permission for the mouse and the keyboard only while a computer is connected that may need it. So the orange sign for sharing
  in GNOME goes away a minute after the last one has gone, or ten minutes where the desktop would ask again. As long as the permission is in use, the menu
  of the icon and the app say for whom Weave is ready, and that nobody controls this computer through it.
  Before GNOME 48 the permission for the edges stays in use, without a sign. The settings say so.
- GNOME and KDE ask whether Weave may capture the input only when a computer is connected that stands at an edge. After a lock with GNOME up to 50 the
  question comes when the screen is unlocked again.
- With GNOME 46, changing the keyboard layout while Weave runs brings no new question of GNOME, also with four layouts or more.

**Which computer went, and which is back**

- On Linux and Windows a short message now says when one of your computers has gone ("MacBook is not here any more"), and when it is back. A gap of less
  than 15 seconds says nothing, and phones never do. If your pointer was over there, you hear at once that it is back here. To turn it off: "Say who goes and
  comes back" in the settings, or `deskweave feature off arrivals`.

**Connecting, to its end**

- Connecting asks where the other computer stands, with a picture: left, right, above or below. Before, the side was guessed without a word.
- You answer once. The other computer takes the opposite side by itself, and follows when you move one of them later. If somebody chose a side on
  both and they do not fit, both say so, with a button. For this, both computers need this version.
- With GNOME, KDE and on a Mac, connecting goes on to "Try it". Before, it ended as soon as the desktop or macOS asked for its permission. The app says before
  that the desktop is going to ask, how often, and what to press there: on GNOME "Turn on the switch, then press Share", with a small drawing. The
  question of the desktop may not name Weave, so the app says that, too. If you said no, "Ask again" is right there.
- If you leave connecting in the middle, a press on that computer on the map goes on there. Later its page has "Set it up" for that.
- When you are over there for the first time, the app says how you come back, on every system.
- In a small app, the page of a device now has a frame while you hold files over it, also with "Name and colour" or a message open: that is where they go.
- A computer that calls itself "nobody" or "This computer" is shown as "Computer nobody", so that the map cannot say something wrong. Letters with
  a pile of accents no longer draw over the line above.

**What the app tells you**

- The map says in a few words why something does not work although the devices are connected. What lies with this computer stands once, below it:
  "Scroll Lock is on", "Your desktop asks". Before, that stood only on the page of the device.
- While another computer controls this one, its name stands below this computer, "Used by MacBook", and the frame of its screen has the colour of the
  MacBook. A press on it shows how to take it back.
- The name of the device whose page is open stands on a filled ground. Before, a red ring stood around its screen.
- A device that is connected while nothing of it is turned on has a green ring instead of a green dot, and "Nothing is on" below its name.
- The last page of connecting says that you can close the app and Weave goes on, and offers to start it when you log in.
- Where a computer stands, and "Forget this device", are now on the page of the device. Before, both were behind the pen "Name and colour".
- When nothing is found, the app also shows the address of this computer, to type on the other one. On Linux it names the firewall as a possible reason.
- The page with the code shows how much time is left.
- "Quit Weave" says that this computer cannot be reached then.

**When your mouse is at a computer with GNOME or KDE**

- With GNOME and KDE Plasma 6, clicks at the edge reach the program there, also right after the pointer touched the edge: a scroll bar, or the button that closes a
  maximised program. The same goes for the wheel and for what you type. Before, the first click, step of the wheel or key within about half a second was lost at an
  edge that leads to another computer.
- When your mouse is at a computer with GNOME 51.0 or 51.1:
  - The pointer comes back at the height where it left the other computer. Before, it always arrived in the middle.
  - GNOME asks only once whether Weave may capture the mouse and the keyboard, if "Remember this selection" stays ticked. Before, it asked at each start. GNOME
    51.2 and later did that already.
  - GNOME no longer asks again when another computer comes in through a new edge, and you can go over the edge right after it. Before, that did not work until Weave
    started again.
- When the part of GNOME 51 or KDE that lets Weave in ends by itself, you can go over the edge again a few seconds later, if you had said yes for good. If it
  ends again and again, Weave tries four times; then "Try again" in the app brings it back. Before, that did not work until another computer came in, or you
  allowed it again.
- With GNOME 45 and 47 you cannot go over the edge to another computer any more, and Weave says so. Another computer can still control them.
- When your mouse is at a computer with KDE Plasma 6, a file, a text or a window that you drag over the edge no longer hangs on the pointer after you let go. The
  pointer comes back, and what you dragged is let go at the edge of your computer. For that, a device that may control it must be connected. Else press Escape.
- A computer that is not paired any more is at no edge, also for the command `deskweave kvm`. Another one can take its place.

**On Linux with X11**

- On Linux with X11, a picture or text that you copy right after something else gets to your other devices. Before, it could get lost when the computer was busy.
- On Linux with X11, Weave no longer needs more and more memory while another computer controls this one: with a fast mouse it was up to 1 MB a minute.

**When the disk is slow**

- A slow or busy disk no longer holds up the mouse, the keyboard and the app while Weave saves something.
- When you end a pairing and that cannot be saved, Weave says that it may be back after a restart. Before, only its log said so.
- When a new pairing cannot be saved, it ends on both devices, and Weave says why. Before, both showed it, and after a restart only the other one did.

**When very much comes in at once**

- Weave goes on when the system has no files left. Commands and devices wait until there are some again.
  If a file cannot be sent because of that, Weave says so. Before, it named the firewall.
- Devices that you have paired get in first when very many calls come in at the same time.

## 0.2.2

**Your own computer is yours**

- With GNOME, KDE, sway and similar desktops you can take your computer back from another one: push your own mouse to the edge, also while the other mouse
  never rests, a key is held there, or Scroll Lock is on there. Before, the push did not count then.
  It does not help while the other mouse makes wide jumps or keeps pulling the pointer away from the edge. For that, let your desktop start `deskweave pause on` for a
  shortcut, or choose "Turn off for now" in the menu of Weave's icon as soon as you can reach it.
- The app now says how you take back a computer with such a desktop, and has a button for it. Before, it said that moving the mouse is enough, which is so only with X11,
  Windows and on a Mac.
- When you use your own mouse while another computer controls yours, you have it back in peace. If the other one comes in against your hand again and again, it has to
  wait longer each time, up to 30 seconds. Before, it could come back every second.

**When the screen locks**

- On Linux with X11, the pointer comes home when the screen of your computer locks. With GNOME on X11 the screen does not lock while the pointer is at
  another computer: there, bring it home before you leave. If another program covers the whole screen, the pointer stays here, as that may be a lock
  screen, and the app says so.
- With KDE Plasma 6 the pointer comes home, too, also when the screen locks by itself. It goes over the edge again after the unlock.
- On a Mac, the pointer comes home sooner.

**When your mouse is at a computer with KDE Plasma 6**

- The pointer goes over the edge at the height where you push it, and comes back at the height where it left the other computer. Before, it always arrived
  in the middle.
- KDE no longer asks again when another computer comes in through a new edge. And when a part of KDE restarts, or you take the pointer back with the keys
  of KDE (Meta+Shift+Escape), you can go over the edge again right away. Before, that did not work until Weave started again.
- A new KDE (tried on 6.8.4) asks only once whether Weave may capture the mouse and the keyboard, if you tick "Allow the application to do this without
  asking next time". Before, it asked at each start.

**When another computer controls yours**

- With GNOME and two screens, its pointer comes in at the right height. Before, it could be too low, or on the other screen.
- GNOME and KDE ask again after a part of the desktop has restarted, if you had said yes without keeping it. Then the other computer gets back over the
  edge, too.

**When you send files**

- When you cancel files that come in while the connection is away for a moment, the sender hears of it as soon as it is back. Before, it waited for
  half a minute and then blamed a firewall.
- When you add files on the phone while others are on their way, and then cancel on the computer, the added ones stay away, too.
- Cancel now also stops a file that the other computer still fetches from a cloud drive. Before, it came after all if that took longer than half a minute.
- When you have cancelled files and then send the same ones again in another order, at most the first try is refused. Before, all were for half a minute.
- Files that are sent together stay one entry in the list, also when one of them has to be fetched from a cloud drive first. Before, that one began a
  second entry.
- When the other computer does not take a file, for instance after a cancel there, Weave says so in plain words.

**Copying**

- After you turn off sending of passwords, the last copied one is forgotten, too, and pictures on their way stop at once. A password that its password
  manager clears from the clipboard is also forgotten.

## 0.2.1

**When you control a computer with Linux**

- The pointer comes in at the edge, at the height where it left the other computer, also with several screens. Before, it appeared where it was last.
- After you have locked and unlocked a computer with GNOME, you can control it again right away. Before, you had to turn it off and on again in
  Weave there. The same when a part of GNOME or KDE has restarted.
- When its desktop hangs, no key stays pressed there any more. After 5 seconds your pointer comes back to you.
- On sway and similar desktops, a computer without a keyboard of its own can be controlled, too, and what you type follows the keyboard layout that
  is set there. If several are set and you switch between them, the first one is used, as before. Caps Lock is as on the computer where you type.

**When your mouse is at a computer with GNOME**

- The pointer goes over the edge at the height where you push it, and comes back at the height where it left the other computer. Before, it always
  arrived in the middle. With KDE, sway and similar desktops, and with GNOME 47, 51.0 and 51.1, it still does.
- GNOME 51.2 and later asks only once whether Weave may capture the mouse and the keyboard, if "Remember this selection" stays ticked. Before, it
  asked at each start and after each lock. After a lock you can also control other computers again right away.

**On a Mac**

- A W stands in the menu bar. What is below it says how things are, and its menu can bring the pointer back, turn everything off for now, open Weave
  and quit. You can turn it off in the settings; then it needs no memory.

**On every computer**

- What other devices send needs far less memory: quick mouse movement, copied texts, files and notifications no longer pile up. Before, Weave could
  take several hundred megabytes.
- On Windows, the pointer goes back when a slow program there has held up the mouse for 5 seconds. Before, old input could go on arriving for a long
  time.
- When you allow nobody any more to control a computer with GNOME or KDE, Weave forgets the permission of the desktop, too. When you allow it again,
  the desktop asks again.

## 0.2.0

**Weave runs on Windows 11 now.** It is one file: a double click installs it, only for you and without an administrator. Nobody has signed the file, so Windows warns
at the first start. [Installing Weave](https://github.com/henildevs/deskweave/blob/main/docs/install.md#windows) says why, and what you can do.

This is the first version for Windows, and an early one. GitHub's machines have tried it a lot, but nobody has used it on a real computer yet. If
something goes wrong, please [tell us](https://github.com/henildevs/deskweave/issues).

**What a computer with Windows can do**

- Share one mouse and keyboard with your other computers, both ways: push the pointer over the edge, and go on over there. This works with Linux, a
  Mac, or another computer with Windows. Capitals come out right also when Caps Lock is on at one computer only, except with Linux on Wayland.
- Bring your mouse home by itself when the computer is locked, asks for permission, goes to sleep, or has a program in front that was opened as
  administrator. The app says why.
- Copy a text or a picture here, and paste it there, both ways.
- Send files and whole folders, and receive them. Files that you drag over the edge on a Mac, or on Linux with GNOME, arrive there, too.
- Join your Android phone: files, what you copy, and its messages in the app.
- Show how things are with an icon beside the clock, and start when you log in.

**What does not work on Windows yet**

- Dragging files over the edge from Windows to another computer. Drop them on the device in the app instead.
- Pop-ups for the messages of your phone.
- Control over the lock screen, over the question "Do you want to allow", and over programs opened as administrator. Windows allows that to no
  ordinary program, and Weave does not get around it.

**Better on every system**

- When you cancel files that are coming while the connection is broken for a moment, they stay cancelled. Before, the next one came as soon as the
  connection was back, and you had to cancel again.
- You can send a file that is only in a cloud drive also if it needs longer than 30 seconds until it begins to come. Before, the other computer gave
  up, and the files behind it did not arrive either.
- When Weave was busy for a long moment, the small picture of what you copied last stayed away until you opened its page again. Now it comes as
  soon as it can.
- When a device is connected but frozen, its connection ends one second after you take a right away from it. Before, that took a
  minute or longer. What waits for such a device can no longer fill the memory.
- A picture that you copy reaches all your devices. Before, only four got it, and nothing told you about the fifth.
- On Linux, an old pop-up about dragged files no longer stays on the screen beside the new one, if the desktop refuses to change it.
- On a Mac, Weave asks a small helper of macOS for the name of the computer. It now starts that helper only from its own place, so that no
  other program with the same name can take its part.

## 0.1.2

- Files that you drag to a Linux computer are no longer easy to miss: each drag has its own pop-up, right away and also over a film that
  fills the screen. It says how far a large file is. And when you drag files from Linux, it says when they were sent.
  On a Mac, Downloads jumps in the Dock when files have come. With the app open, what has just come stands where its progress was, with
  "Show".
- The screens on your desk have a new picture: one ribbon of five bands that runs from one computer into the next.
- A computer now has the same colour on every screen. You change it in the settings on that computer. For this, all computers need the
  new version.
- A picture that you copied on another computer is shown, small, below "Last copied". Before, only its size in pixels stood there.
- A folder that came in is shown as one, with a folder sign and the word "Folder". It looked like a file.
- When a computer goes away while your pointer is there, the app shows it within about 5 seconds, not after a minute: with a crossed-out
  Wi-Fi sign on its screen, and words that say what to look at.
- On Linux with Wayland, the mouse of a computer that another one controls no longer gets stuck at the edge. Push it there as always:
  you have control again, and the pointer goes over.
- Capitals come out right when Caps Lock is on at one computer and off at the other: the computer that your pointer goes to follows the one with
  the keyboard. For now only between Macs and Linux computers with X11, and both need this version.
- Weave has a new logo: a W with five bands woven through it. The icon in the panel or beside the clock is a W, too, and what is below it says how
  things are.
- Installing looks nicer: on a Mac a ribbon leads from Weave to Applications, and software centres on Linux show pictures of Weave.

## 0.1.1

- On a Mac, an update should no longer take the permission "Accessibility" away. **If you come from 0.1.0, allow it one last time:** take Weave out
  of that list in System Settings, and turn sharing on again in Weave.
- A computer whose connection was lost is called more than once, so it is back sooner after sleep.
- Copying a text, then a picture, then the same text again now brings the text to the other computers. Before, they kept
  the picture. And a large picture that needs a while no longer lands on top of what you copied after it.
- When you send several files and a computer sleeps for a moment, the rest of them now arrives, too.
- When you no longer let a computer control this one, it stops at once. Before, what it had sent just before could still move the mouse.
- Weave also runs if another program uses its port for finding devices (UDP 1716). When a search finds nothing, the window says so.

## 0.1.0

**This is an early version, and things may still change.** It was tried a lot on GitHub's machines, and only a little by
hand so far. If something goes wrong, please [tell us](https://github.com/henildevs/deskweave/issues).

The first release. Weave joins your computers with Linux and macOS, and your Android phone. Everything stays in your
own network: there is no account and no server.

**What you can do**

- Connect two computers: open Weave on both, and compare a code. Nothing is shared until you say so, for each
  device on its own.
- Use one mouse and keyboard on both. Move the pointer over the edge of the screen, and it goes on over there. This works
  from Linux to a Mac, from a Mac to Linux, and between two of the same kind.
- Copy text or a picture on one computer, and paste it on the other. What a password manager marks as secret stays
  where it is.
- Send files and whole folders, by a button or by dropping them on the device in the window.
  From a Mac, and from Linux with GNOME 46, 48, 49 or 50, you can also drag them over the edge of the screen, once you
  have turned that on for the device. A computer with Linux then says where they are, and shows them in their folder.
- With an Android phone, through the free app KDE Connect: see its notifications on your computer and answer
  them, share what you copy, and send files.
- Turn everything off for now with one press. An administrator can lock features off.

**What is not there yet**

- Windows, and Linux on ARM.
- Dragging a file over the edge from Linux with another desktop than GNOME.
- The screen or the sound of the other computer.
- An icon in the menu bar of a Mac. "Quit Weave" is in the settings of the window.
- Updates by itself. A new version is installed over the old one, see
  [Installing Weave](https://github.com/henildevs/deskweave/blob/main/docs/install.md).

**Good to know**

- Apple has not checked the app for the Mac. macOS stops it at the first start, and again after each update.
- On a Mac, sharing the mouse and keyboard needs the permission "Accessibility". It has to be given again after each
  update.
- With Wayland, sharing the mouse and keyboard needs GNOME 45, KDE Plasma 6.1, sway or Hyprland, or something newer.
  Ubuntu 22.04 and Debian 12 are older: there it works only in a session with X11 ("Ubuntu on Xorg").
- With Wayland on KDE, sway or Hyprland, let go of the mouse button before you go over the edge. Otherwise what you hold
  may hang on the pointer until the next click.
- If the mouse ever does not come back on GNOME, Super+Shift+Escape brings it home.
- While a password is typed on a Mac, macOS keeps the keyboard for it.
- Both devices have to be in the same network. A guest network often keeps them apart, and a firewall may be in the way.
