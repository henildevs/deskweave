# What a device may use

A paired device may do nothing until you allow it. Each device has its own choice, and it counts
for this computer only: the other device has its own settings.

This page describes the branch `main`, so some of it comes only with the next version. What 0.3.1 can do stands on
[its own page](https://github.com/withweave/weave/blob/v0.3.1/docs/features.md).

```sh
deskweave allow "My phone"                      # show what you can allow it
deskweave allow "My phone" clipboard files      # it may use these now
deskweave deny "My phone" files                 # and this no more
deskweave feature off files                     # no device may use it any more
```

| Word | What it allows | Offered for |
|---|---|---|
| `clipboard` | share copied text and images, both ways | all |
| `files` | send it files, folders and links, and receive them | all |
| `drag` | send it files by dragging them over the edge (from a Mac, or from Linux with GNOME 46, 48, 49 or 50) | computers |
| `control` | use this mouse and keyboard on it | computers |
| `be-controlled` | let it control the mouse and keyboard **here** | computers |
| `swap-control` | swap Control and Command (Super) in what it types here; allows nothing else | computers |
| `notifications` | show its notifications here | phones |

- A change counts at once and for good. The device is away for a second or two then: it has to
  connect again to learn the new choice. If files are on their way, the rest may not arrive.
- A device that is offline can be changed too.
- Each `allow` and `deny` says what the device may use now. `deskweave devices` says it for every
  paired device.
- After pairing, Weave offers only what fits the kind of device: phone or computer. Everything
  is offered for any other kind. This is only a proposal: you can allow every word to every device.
- `allow` tells you if the other device does not allow it yet, as far as it can see that. If the
  other one is a computer with Weave, it also tells you the word to type there: for `control`
  that is `be-controlled`, and the other way round.
- With a phone, copied text goes to it by itself. To send text from it, tap "Send clipboard" in the
  KDE Connect app.
- Lines to copy have the name of the device only if it is a simple one and no other device has it.
  Else they have its ID, or the start of it.
- Unpairing forgets the choice. A device that is paired again starts with nothing.
- `deskweave allow <device> be-controlled` is a big step: that device can then type here. Allow it
  only for a computer of your own.

`clipboard` and `files` have parts. Name one of these ids to change only that part. For example, after
`deskweave deny MacBook clipboard-receive` what you copy still goes to the MacBook, and what is copied there stays there:

| Id | What it does | Word |
|---|---|---|
| `clipboard-receive` | text that is copied on the device can be pasted here | `clipboard` |
| `clipboard-send` | text that is copied here goes to the device | `clipboard` |
| `clipboard-images-receive` | the same for images from the device; needs `clipboard-receive` | `clipboard` |
| `clipboard-images-send` | the same for images from here; needs `clipboard-send` | `clipboard` |
| `files-receive` | receives files, folders, links and texts that the device shares with this computer | `files` |
| `files-send` | sends files, folders and links that you choose to the device | `files` |
| `files-drag` | takes files that you drag over the edge to the device; needs `files-send`, and `control` for the way there | `drag` |
| `kvm-send` | moves the mouse and keyboard here over to the device | `control` |
| `kvm-receive` | lets the device control the mouse and keyboard here | `be-controlled` |
| `swap-control` | Control and Command (Super) change places in what the device types here; does nothing without `kvm-receive` | `swap-control` |
| `notifications-receive` | receives the notifications of the device | `notifications` |
| `mdns` | finds other devices on networks that filter broadcasts | none, see below |
| `icon` | shows an icon in the panel of Linux or beside the clock of Windows | none, see below |
| `arrivals` | says in a pop-up when one of your computers goes or is back; comes with the icon, not on a Mac | none, see below |

`clipboard-images` still works, too, and means the images both ways. What older versions saved stays as it was: both ways. If you go back to an
older version, it does not know the four new ids, and the clipboard is off until you allow it there again.

`mdns`, `icon` and `arrivals` belong to no device and are on from the start. `deskweave feature off icon` turns
the icon off for the whole computer, `deskweave feature on icon` on again.

What `arrivals` says: `“<name>” is not here any more`, when a computer was away for 15 seconds, and `“<name>” is connected`, when that one is back. After it was
here for less than three minutes, its next return is told only once it has stayed for three. If files did not arrive, it says that too. If your
pointer was there, you hear at once that it is back here. About the same computer there is one message a minute
at most. Phones are never named. What shows the icon also shows this, so without `icon` there
is none of it. Without `arrivals` the messages about files still come: they go with `files`. The icon need not be seen for that: it works on GNOME without the extension for icons, too.

A feature that no paired device may use opens no connection, uses no processor time, does not touch
your clipboard, mouse or keyboard, and gives its memory back. One exception: if you take away only
`clipboard-images`, the last image stays on your clipboard until you copy something else.

`deskweave features` shows who may use what on this computer:

```
clipboard     MacBook (without clipboard-images), Kitchen laptop
files         (off)
drag          (off)
control       MacBook
be-controlled (off)
swap-control  (off)
mdns          (on)
icon          (on)
arrivals      (on)
Fits none of your devices: notifications
```

| It says | Meaning |
|---|---|
| names | these devices may use it. If two have the same name, the start of the ID is behind it |
| `(off)` | no paired device may use it (`mdns`, `icon` and `arrivals`: you turned it off) |
| `(locked off)` | your administrator turned it off. If only a part is locked, the line ends with, for example, `; files-send is locked off` |
| `(not built in)` | this program was built without it |
| `(off for now)` | you turned everything off with `pause on` |

## When one computer sets up both

Right after two computers were connected with the number, one of them can choose for both what they share: mouse and keyboard,
clipboard and files, both ways or only one. In a build with [`screen`](#seeing-the-screen-of-another-computer) the screen is there, too.
So you do not have to do it twice. This works for 10 minutes, and only for these two:

- It ends as soon as you press "Done", change something for that device by hand, turn everything off for now, use the emergency keys, or start
  Weave again. After that each computer has its own choice again.
- What your administrator has locked stays off, and then it stays off on both.
- Your system asks its own questions only after you went on from the page that explains them.
- If the app is not in front while the other computer adds something or is done, a pop-up says what is shared now. There are no pop-ups on a Mac
  yet: there it stands in the app when you open it.

## The colour of a computer

Each computer has one colour, and every app shows it in that colour. So orange on this screen is the same computer as
orange on the other one.

- **To change it,** open the settings in the app **on that computer** and press a colour. The others follow at once. Nothing is
  interrupted, also no file on its way.
- **Crossed out** is a colour that a paired device already has.
- **If two paired computers have the same colour,** one of them takes a free one by itself: the one whose colour nobody picked. If that does not
  decide it, the ID does. There are six colours, so with more than six computers two may look the same.
- **A phone, and a computer with another program or an older Weave,** cannot tell a colour. Each app gives them a free one, and you can
  change it in the app under "Name and colour", also while it is not connected. The other computers do not learn that.
  This computer never takes a colour that you gave to one of them, unless you pick it.
- A colour that you chose earlier for a computer counts until that computer has this version, too.

## What the map tells you

The first page of the app shows your devices where they stand. A green dot says that a device is connected and something is turned on for it, a green
ring that nothing is. If something is not as you expect, a few words stand below the computer where the cause lies, and its page says more:

| It says | Meaning |
|---|---|
| nothing | all is well |
| "Used by MacBook", below this computer | the MacBook controls this computer now. The frame of its screen has the colour of the MacBook. Press it to see how to take it back |
| "Go left to come back", below this computer | your pointer is on another computer |
| "Scroll Lock is on", below this computer | the pointer stays on the computer where it is until you press Scroll Lock again |
| "Disconnected", with a crossed sign | it is not connected. It connects by itself when it is back. While Weave is off, this is not said |
| "An app blocked it", "Was used remotely", "Maybe it was locked", "Screen was covered" and others | why the pointer came back or stayed here. It says how it was, because that may be over by now. It goes away after ten minutes, when the pointer goes over the next time, or with "OK" on its page, which says more |
| "It took no files", "A key was held here", "No file to send" and others | why files that you dragged over the edge stayed here. It goes away in the same way |
| "Place differs there" | each of the two computers was put on a side by hand, and the sides do not fit. Its page says which side each means, and has the button that takes over the other one |
| "Nothing is on", with a green ring | it is connected, but you allow it nothing yet |
| "Waits for its yes", with a green ring | you allow it something, the other side does not yet |
| words in red, such as "Your desktop asks" | something has to be done here |

To move a computer to another side, drag it on the map, or choose under "Stands" on its page. "Forget this device" is at the end of the page.

The first time, connecting asks for the side: "Where does the MacBook stand?" You answer on one computer; the other one takes the opposite
side by itself. It also follows when you move a computer later, on whichever of the two you do it. While the mouse is at another computer
it waits until the mouse is home. A computer with Weave 0.2.2 or older does not hear of it: say there, too, where this one stands. The app
reminds you.

One line at the bottom says what is still missing, one thing at a time: a computer with which nothing is shared yet, a Mac that still has to
allow the mouse and keyboard, and once the question whether Weave shall start by itself when you log in. While another computer looks for this
one, "+" becomes a button with its name.

## Connecting two computers

1. Open Weave on both. They find each other. One shows a number of four digits, and you type it on the other one.
2. On one of the two you choose what to share. It counts for both, and nothing is on before. "Choose here" on the other one takes that over.
3. You say where the other computer stands, if you share the mouse. Then push the mouse over that edge, and back.

- **On a Mac and on Windows** the first page says what the system will ask, and Weave starts only when you go on from there.
- **They do not find each other:** after ten seconds the page offers "It is open there". It says what can be in the way, and lets you type
  the address that the other computer shows.
- **To leave it** press Escape, or "Back" where it stands. What is still to be chosen goes on when you press that computer on your desk. After ten
  minutes each computer has its own page for what it shares.
- **A phone** has no page here. It is connected with the command, see [The icon in the panel](#the-icon-in-the-panel).
- Where your system is set to show no animations, nothing moves: everything is there at once.

## Everything off for now

`deskweave pause on` turns everything off for all devices, also what is on its way. They stay paired
and connected, but may do nothing. `deskweave pause off` brings back what each one may use. A pause
lasts over a restart. What you `allow` during a pause works after it. The icon stays: its menu ends
the pause too.

## Coming from an older version

There, one switch counted for all devices. At the first start, each paired device may use what was
on for all until then, so what worked goes on working. Only the two halves of mouse and keyboard
are left out for phones, which cannot use them. Look at the choice of each device once, and take
away what it does not need. If you go back to an older version, everything is off there.

The commands `clipboard on`, `clipboard images on`, `kvm receive on`, `kvm send on` and
`notifications receive on` are gone. They now name the new one.

## The icon in the panel

It is a W, and what is below it tells how things are: nothing (nobody is here), a wave (connected), an
arrow to the right (the pointer is on another computer), an arrow to the left (another computer uses this
one), or a box on a line (something is on its way). Two bars without a W: turned off for now. The menu
says the same in words. There you can bring the pointer back, stop what is being sent or received, turn
everything off for now and on again, open the app, and quit. After you quit, no device can reach
this computer until Weave starts again. The menu does both at once, also while files are on their way: they stop, and have to be sent again. In the
settings of the app "Turn off for now" and "Quit" say so while there are such files, or files that wait. If you only close the app, they go on.

Nobody can bring a question onto your screen from outside. In the app, "+" can become "Connect <name>" while a computer
near you is looking for another one, and nothing happens until you press it. Two computers connect with the number that
one of them shows. A phone is connected with the command only: `deskweave devices` shows the code of its question, and
`deskweave accept <code>` says yes to it.

KDE Plasma and most other desktops show such icons. GNOME needs the extension "AppIndicator and
KStatusNotifierItem Support", which Ubuntu has already. Without it there is no icon, but the pop-ups
still come. The app's settings say so: "This desktop shows no such icons". You can leave the
switch on: the icon comes as soon as there is a panel for it.

Windows puts new icons behind the small arrow beside the clock. To see it always, drag it from there to the
clock. A click opens the app, the other mouse button the menu. A click on the pop-up opens the app, too.

On a Mac the W is in the menu bar, and a click opens the menu. If the bar is full, macOS hides what does not fit.
On macOS 26 you can also choose it yourself: System Settings, Menu Bar, "Allow in the Menu Bar". When macOS does
not show the W, the settings of Weave say so. There are no pop-ups on a Mac yet: what they would say stands in
the app.

## Starting when you log in

`deskweave login on` starts Weave each time you log in, `deskweave login off` ends that, and
`deskweave login` shows how it is. This changes one entry and nothing else, and counts from the next login:

- Linux: `~/.config/autostart/deskweave.desktop`
- macOS: `~/Library/LaunchAgents/io.github.withweave.weave.plist`
- Windows: the value `Weave` in the registry, in `HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run`

Hyprland, sway and niri read that folder only in a session that systemd leads, for example with `uwsm` or `niri-session`.
Otherwise they need one line in their own settings. The app says so below the switch, and copies the line for you; Weave
never writes into those settings itself. The line starts Weave only while the switch is on, so it can stay there.

Windows has a switch of its own for this, in Settings, Apps, Startup, and in the Task Manager. If you have turned Weave
off there, it stays off: Weave shows "off", and `deskweave login on` tells you where to turn it on.

It is "on" only if the entry starts the copy of Weave that runs now. So after you have moved the
program, turn it on again. Before you delete a copy by hand, turn it off, because the entry would stay. This is no
feature, so the policy file below does not lock it.

Some places are refused, and the answer says so. On a Mac: a copy that runs from a disk image, move it to
Applications first. On Linux: a copy in `/tmp`, `/var/tmp`, `/dev/shm` or `/run`, and a path with `%`, `$`,
`"`, a backquote or a backslash, which not every desktop can start. Spaces work.

## Receiving files

`deskweave allow <device> files` allows it, and sending too. Then share something with this computer
in the KDE Connect app of your phone, or on the other computer.

- Files go to your Downloads folder, or to the one you choose with `deskweave files folder <path>`.
  If that folder is gone (a drive that is unplugged), they go to Downloads meanwhile.
  The app lists the last files on the page of the device they came from. That list begins anew with each start of Weave. While it is empty, the
  page names the folder instead, and "Open" shows what is in it.
- **Nothing is ever opened by itself.** On Linux and Windows [a pop-up says](#dragging-files-over-the-edge) when files are there.
  `deskweave files` lists what came.
- A file never replaces another one: the second `photo.jpg` becomes `photo 2.jpg`.
- On Windows some names are changed, because Windows would hide their ending or treat them in a special way:
  `invoice.pdf.lnk` becomes `invoice.pdf.lnk.download`, `desktop.ini` becomes `_desktop.ini`, and `NUL`
  becomes `_NUL`. The list shows the new name. If you trust the sender, give the file its old name again.
- A folder is there when all of it has come, and not before. It never replaces or fills another one: the
  second `Photos` becomes `Photos 2`.
- A link or text that a device shares is copied to your clipboard only if this device may use
  `clipboard`. `deskweave files text` prints the last text in any case.
- `deskweave files cancel <number>` stops it, and all else that this device is sending
  now. The incomplete file is deleted.
- "Size unknown" means that the sender did not say how large the file is, so it may be incomplete.
- About 100 MB of the disk always stay free. A file that needs more is refused.

## Sending files and folders

After `deskweave allow <device> files`:

```sh
deskweave send "My phone" photo.jpg notes.pdf https://example.org/
```

- The device is its name, its ID, or the start of its ID. It must be paired and
  connected, and allowed to use `files`.
- What starts with `http://` or `https://` is a link. After `--`, nothing is a link.
- If one file is missing, nothing at all is sent.
- **"Arrived" means that the other computer has saved them.** **"Sent" means only that all bytes left this
  computer**: a phone, and Weave up to 0.2.3, do not say whether they saved a file.
- Ctrl-C ends only the display. `deskweave files` shows what is going on, and
  `deskweave files cancel <number>` stops it. With `--no-wait`, the command returns at once.
- One selection after the other goes to a device; up to 16 more wait. If a file fails, those behind
  it in the same selection are not sent.
- If the connection breaks off between two computers, the rest goes on by itself when the other one is back, for up to 24 hours. Both need Weave 0.3.0
  or newer, and it must not be started again on either of them meanwhile.
- On Linux, each device that may use `files` also gets an entry `Send to <name> (Weave)`
  in Files (under Scripts), Caja (Scripts), Nemo and Dolphin, if they are installed. Taking `files` away removes
  the entry. Only files with the line `# Made by Deskweave` are ever changed or removed. If something
  fails, a pop-up says it, as long as the icon is on. `deskweave files` lists it, too.
- "... did not fetch the file": a firewall on this computer may block `deskweaved`, or the
  other device does not allow it.

In the app, open the device and press "Send files" or "Send a folder", or drop files and folders on the device.

### Whole folders

`deskweave send "My laptop" Photos` sends the folder with all that is in it. That works between computers
that both have Weave, in a version that knows folders. KDE Connect cannot take folders, so for a phone
the command says so, and nothing is sent. The app has no "Send a folder" there. Choose the files in it instead.

- It arrives complete or not at all. If something breaks off, nothing of it is left on the other side.
- **Not sent:** links (on Windows also junctions), pipes and devices in the folder, and what goes away meanwhile. At the end you see
  `sent Photos, 3 items were not sent`. If a file or folder in it may not be read, all of it ends, and the
  message names it.
- **What gets lost:** programs and scripts lose the right to run, as every received file does. So a program
  of a Mac (`.app`) does not start on the other side. Pack it as a zip file first. Folders get the time at
  which they arrive; files keep theirs.
- Characters that some disks refuse (`:`, `?`, `*`, `"`, `<`, `>`, `|` and `\`) become `_`, dots and spaces at
  the end of a name go away, and a very long name is cut. If two names are the same after that, the second
  one gets a number.
- On Windows the names are changed as for single files, except that `.local` at the end of a name stays: `.env.local`
  belongs to the folder. Files of OneDrive or another cloud drive that are not on your computer are downloaded for
  sending, as if you copied them. If that is not possible, the folder is not sent, and the message names the file.
- At most 1 000 000 files and folders, 32 folders in each other and 16 TiB.
- **Open only what you trust.** A project folder brings its `.git` with it, and git runs commands that stand
  in the configuration there. It is like an archive that you unpack.

## The notifications of your phone

`deskweave allow <phone> notifications` allows it. In the KDE Connect app on the phone, allow
"Notification sync".

On Linux each new one pops up on the desktop, with its icon and its buttons. If the desktop has a
field for replies (KDE Plasma has one, GNOME does not), you can reply there. Closing a pop-up
changes nothing on the phone. On a Mac and on Windows nothing pops up yet: see them in the app, or use the commands. They work
on all systems:

- `deskweave notifications` lists them, the newest first, each with a number.
- `deskweave notifications dismiss <number>` takes one away, on the phone too if the phone allows it.
- `deskweave notifications action <number> <button>` presses its button 1, 2 or 3.
  If it has changed since you listed it, nothing is sent: list it again.
- `deskweave notifications reply <number>` sends the text that you type as a reply.

The app shows the last one on the page of the phone, if you allow it. "Open" shows all of it, with
its buttons (in quotes) and a field for your answer. The line at the top says which app on which phone
it came from. Only Return and "Send" send the answer. If the phone is not connected, or if the
notification has changed or gone meanwhile, nothing is sent, the app says so, and what you typed stays.

Good to know:

- What the notifications say is kept in memory only, at most 50 for each device, and is never
  written to a file or a log. Taking it away, or unpairing the phone, forgets them at once. Their
  icons are files in Weave's runtime folder, and go with them. Icons can be missing for what
  the phone showed before you allowed this.
- What the lock screen shows is a setting of your desktop.
- What another computer sends under the name `Weave`, or `Deskweave`, is left out: these are our own pop-ups,
  sent back. An app of a phone may have that name.
- `deskweave notifications` says after `pop-ups:` if they do not work, and why.
- Many at once: each device can show 5 pop-ups and then one each second. The others are in the list.
- When only a detail changes, like the progress of a download, the pop-up on screen changes too.
  GNOME would show it as a new one each time, so there it keeps the old text until there is real
  news. The list always has the newest.
- If you press a button on a pop-up that is not up to date any more, nothing is sent. The current
  one pops up, and you can decide on that one.
- A phone that may not use it is told so when it connects, and sends no notifications.

## When a setting cannot be saved

If a choice cannot be saved, `deny` still works, with a warning that it will be on again after a
restart. `allow` fails.

If a copied image does not arrive, type `deskweave allow <device> clipboard` on both computers: each must
allow it to the other one, and the word brings the images. On the computer that sent the image,
`deskweave clipboard` says after 30 seconds if the image was not fetched.

An image or a file is fetched from the computer that sends it. If a firewall there blocks incoming
connections, it does not arrive. Text, pairing, and mouse and keyboard still work if that computer
made the connection. Weave does not change firewall settings and does not go around them: only
the owner or administrator of the computer can allow `deskweaved`. After that, type
`deskweave refresh` there: the computers then look for each other again.

## Dragging files over the edge

From a Mac, or from Linux with GNOME 46, 48, 49 or 50, to any computer with Weave. On the computer with the files:
`deskweave allow <device> control drag`, and give the other computer its place. On the other one, the first needs
`be-controlled` and `files`. The app has it as a switch on the page of the device.

Take files or folders in Finder or Files, push them against the edge, and let go on the other computer: they are
sent to its folder for received files. It is always a copy, and the originals stay where they are. On a Mac it takes
about a second at the edge, because the drag has to end there first.

On GNOME, Weave ends the drag by pressing Esc, with what lets another computer control this one. So
a device that is allowed `be-controlled` there must be connected, too; else the app says so. The pointer may
flicker at the edge, that belongs to it. It does not work with files out of a program that runs under XWayland. XWayland itself has to run:
GNOME starts it for the first program that needs it, and Weave does not. On other Linux desktops and other versions of GNOME, dragged files stay
where they are.

On Linux a pop-up tells you each step, as long as the [icon](#the-icon-in-the-panel) is on:

| When | On the computer that they go to | On the computer that they come from |
|---|---|---|
| The pointer brings them over the edge | "3 files from Studio. Let go to put them into Downloads." | |
| You let go, and they take a while | "On the way to Downloads: 40 %" | |
| They are there | "3 files are in Downloads", with "Show in folder" | "3 files were sent", when the last one has left |
| They are not | "Not all of the 3 files arrived", and why | "Not all of the 3 files were sent", and why |

When you change your mind, it goes away. Each drag has a pop-up of its own, which takes the place of the one before, at most
one each second. How far a long one is, is told for the first ten seconds; after that look into the app. What you hold in
your hand is shown even when a program fills the screen, when "Do Not Disturb" is on, or when other pop-ups wait. If the files need
longer than about ten seconds, how it ended may come later in those cases. Wayland lets no program draw at the pointer, so the words are where all pop-ups are. GNOME has no
switch for these pop-ups alone: if you do not want them, turn the icon off.

Files that come or go in another way have such a message, too, on Linux and Windows, once all is quiet. Not while the app is in front: then it says so itself.
On Windows a press on the message opens the app.

On a Mac, the folder for received files jumps once in the Dock when files are there, if it stands in the Dock, as Downloads does on
a new Mac. More than that would need another permission. What was sent from a Mac, and why something did not cross, only the app
shows there.

With the app open, the map shows files on their way: the screen where they arrive is dark, and its picture comes back from the left. An arrow on both
screens says from where to where, and "Stop" is on it. For a phone this computer shows it. Below it stands how many are not there yet, and
about how long it takes: "3 files, 2 min left". If files and folders are mixed, or if it comes from another computer, only the time stands there.

What has just come stands for ten seconds: on the map below this computer as "3 files in Downloads", with "Show" on its screen, and on the page of the device.
The folder is the one where the files lie. If they lie in more than one, or its name is too long for the map, it says "3 files arrived", also with "Show". So it does
with more than 20 files at once: "25 files arrived". If this computer
has something else to say, such as who uses it or that files are still on their way, "3 files arrived" stands below the computer they came from.
So does what came from a second computer. On a small map there is no "Show", only on the page of the device. Then it
is the first one in the list below. The list of all is in the app and in `deskweave files`. What you have sent is told there for ten seconds, too: "3 files arrived"
with a tick, or only "3 files sent" if the other device does not say whether it has them.

- Let go before the pointer is over there: that is an ordinary drop at home, or nothing happens.
- Esc on the other computer, or coming back with the button held: nothing is sent.
- With Shift, Control, Option or Command held on a Mac, or Alt on GNOME, files stay at home. So they never cross if you
  have set `"crossModifier"`, and the app says so. With Control or Shift on GNOME they cross, always as a copy.
- Only files cross. A text, a window, or a picture out of a web page stays.
- If macOS asks whether Weave may read a folder, answer it and push once more.
- At most 10 000 files at once. A folder counts as one.
- Why something did not cross stands in the app for ten minutes. On Linux a pop-up says it, too.

## Using one mouse and keyboard for two computers

1. Pair the two computers.
2. On the computer that you want to drive: `deskweave allow <device> be-controlled`, where
   `<device>` is the name of the one with the mouse. A Mac asks whether Weave may control it.
   Turn it on in the settings that open, then type the same command again.
3. On the computer with the mouse: `deskweave allow <device> control`, and
   `deskweave kvm place <device> right` (or `left`, `top`, `bottom`), where `<device>` is the name of
   the other one.

An edge opens only when both computers allow it, so the pointer never gets stuck there.

Push the pointer against that edge for a moment, and it goes over, at the height where you push. In the top corners of a screen, where
the button lies that closes a program, push a little longer. From a computer
with GNOME 45 or 47 it does not go over, as these desktops cannot do that. Push it back the same way, or:

| Keys | What they do |
|---|---|
| Right Alt twice, quickly | the pointer comes back |
| Ctrl+Alt+Super+Esc (Super is the Windows key) | the pointer comes back, and `control` is taken away from every device, until you allow it again. On a computer that another one controls it only ends that, and `be-controlled` stays allowed; with Wayland the keys do nothing there, see below |
| Scroll Lock | the pointer stays on the computer where it is; again: it is free |

The first time after each start, a pop-up on Linux says where the pointer is and how it comes back.

While the pointer is at the other computer, all you type goes there, also if a dialog opens here.

On Wayland, Scroll Lock works only while the pointer is on the other computer.

Keys go by their place on the keyboard, and the layout of the computer that is controlled says what they write. So choose the same layout on both.
A Mac has some characters at other places than a PC: in the German layout, for instance, @ lies on L there, so press AltGr+L for it on the keyboard of the PC.
On sway (tried on 1.9), what another computer types follows the first layout if you have set up several. And when you change the layout there with a
command, the old one counts until a key is pressed on the keyboard of that computer.

Right Alt works over there, too, as AltGr or for instance as Compose key. Pressed alone, it arrives with the next key or after 0.4 seconds, as Weave first
waits whether you press it twice. AltGr that you hold while the pointer goes over counts there for the next key; for more, press it
again. On GNOME, sway, labwc and KDE Plasma 5.27 Weave does not learn that it is held already: press it again there.

How you take back a computer that another one controls:

- X11, Windows and a Mac: move its own mouse, or press Ctrl+Alt+Super+Esc there.
- Wayland (GNOME, KDE, sway and the like): push its own mouse to an edge that leads to a computer. Or choose "Turn off for now" in the menu of
  Weave's icon or in the app, or type `deskweave pause on`. On GNOME you can also stop it in the bar at the top. Weave does not get the keys that
  are typed there, but you can let your desktop start `deskweave pause on` for a shortcut of your own.

While another computer controls this one, its own mouse still works. On X11, Windows and a Mac, using it ends
the control at once. On Wayland, Weave sees that mouse only at an edge that leads to a computer: push it
there as always. That ends the control, and the pointer goes over. If `control` is not allowed for the
computer there, only the control ends, and also while the other computer is in use at that moment, holds a key or a button, or has Scroll Lock on:
then push for about half a second, and once more to go over. Both mice move the same pointer, so if the other one keeps pulling it away from the
edge or makes wide jumps, turn Weave off for now instead: with a shortcut for `deskweave pause on`, or in the menu if you can reach it. Files that you drag stay here. This was tried on GNOME, KDE and sway.
What the other computer types during such a push arrives. But if somebody over there types very fast (20 keys a second) while their pointer trembles at such an
edge of a computer with GNOME, about 1 key in 100 gets lost, and 3 clicks in 100.

After you have used your own mouse or the emergency keys, the other computer cannot come in for a second. If it comes in again soon after, against
your hand, so that you take yours back again at once, it has to wait for 2 seconds, then 4, 8, 16, and at most 30. Its pointer stays there meanwhile,
and Weave there says that your computer cannot be controlled right now. It begins with one second again after 10 seconds without this, after a visit
of more than 2 seconds, and when you go over to that computer yourself. So who works at two computers with the mouse of each does not wait. On Wayland your
mouse takes yours back by a push at the edge. If that takes you more than 2 seconds, the wait does not grow.

If the desktop of the computer that is controlled hangs, on GNOME, KDE, sway and the like, what you type arrives when it goes on, if that takes less than 5 seconds.
After that your pointer comes back, so that nothing lands in another program later, and what you typed meanwhile may be lost. Go over the edge again
when it works. It may also be lost if another computer that controlled this one before goes away during the hang.

When a computer with GNOME is locked, nobody can control it from another one. After you have unlocked it, go over the edge again: it works by itself.
If you stop the control in the bar at the top of GNOME, it stays off until you turn it on again in Weave on that computer, or Weave starts there again. `pause on` and then `pause off` turns it on again, too. Only if you lock the screen in the same second, it can come back after the unlock: GNOME does not tell the two apart.
GNOME up to 50 asks again whether Weave may capture the input after each lock and each start, but only when a computer is connected that you placed at an edge.
From 51 on it asks once, if you leave "Remember this selection" ticked: after that Weave
starts, and comes back after a lock, without a question. When nobody may control this computer any more, Weave forgets that permission, on KDE as well: GNOME or KDE asks again when you allow it the next time. KDE and sway let a computer be controlled while it is locked, too.
KDE Plasma asks after each start, too. A new one (tried on 6.8.4) does not ask again if you tick "Allow the application to do this without asking next time" in the question.
If that question was closed or answered with no, the mouse stays on this computer. A pop-up says so, at most once after each start of Weave, and the menu of Weave's icon
has the line "The mouse stays here. Ask again" while a computer is connected that the mouse could go to. A click on either brings the question back. Nothing asks again by itself.
When GNOME or KDE Plasma 6 locks the screen, also by itself, the pointer comes home. It goes over the edge again after the unlock.

In its bar at the top, GNOME shows an orange sign for sharing as long as Weave may use the mouse and the keyboard of this computer: while another computer is connected that may control it,
or that stands at one of its edges. It does not mean that somebody uses this computer, or sees the screen: Weave never shows the screen to anybody. The stop button of the sign ends it until you allow it again in Weave.
The sign goes away a minute after the last such computer has gone. Where the desktop would ask again, it is ten minutes. The menu of Weave's icon and the app say who is ready.
Before GNOME 48 the permission to go over the edge stays open while Weave runs, without a sign. The settings say so. Weave reads nothing there before the pointer touches an edge with a computer.

GNOME and KDE ask you once whether Weave may control the computer. sway, labwc, Hyprland and the like never ask: there `be-controlled` in Weave is the only lock on that door. It is off
for each new device. Give it only to a computer that you trust: with it, whoever sits there can type here whatever you could.

GNOME 46 (Ubuntu 24.04) has an error with which it can crash, and all programs that are open with it:
- **Keyboard layouts.** After Weave has ended or was updated (it starts anew then), or after the screen was locked, and until you log out: save your work before you add or
  remove a keyboard layout, change an option of the keyboard, or change to a fourth layout. Changing between two or three layouts is safe. It happens if a computer that
  this one may control was connected since you logged in. Newer versions of GNOME do not have this.
- **Screens.** Before you unplug or rearrange screens, bring the pointer home and move the mouse well into a screen that stays. If a screen has gone while your pointer was
  on another computer, move the mouse onto a screen that is left before you open anything. Weave waits, too: the question whether it may capture the input comes about
  ten seconds after you move the mouse again, and until then the pointer stops at the edge. The same after GNOME's own keys that end the capture (Super+Shift+Escape).

This happens with any program that captures the mouse and the keyboard through the desktop.
And on GNOME 46: if a lower screen stands beside a higher one, nothing goes over the upper edge.

On Windows the pointer also comes home by itself, or stays there, and the app says why: a program that was opened as
administrator is in front, the computer is locked or asks for permission, somebody uses it through a remote desktop, or it
goes to sleep. While the menu of the icon is open, the pointer stays, too. Scroll Lock counts as soon as its light is on.
A finger or a pen on the screen does nothing over there. A mouse that tells places instead of steps, such as the one of a
virtual machine, does not go over the edge.

While your pointer is on another computer, and only then, Weave on Windows takes in all keys and all input of the
mouse. Windows sometimes ends that without a word. Weave notices it within about a second, or as soon as the mouse or
the keyboard rests, and begins again; what you type in between lands on this computer. All else goes to the computer
that you control, and Weave writes it down nowhere. But programs that steal passwords listen in the same way. So a
protection program may warn of Weave or block it, and a game with protection against cheating may refuse to start. We
have not tried such games. If one refuses, quit Weave and try again.

Touchpad gestures with three or four fingers always act on the computer with the touchpad: the
desktop does not pass them on.

On GNOME, a text or a window that you drag against the edge stays on this computer, and a file does
unless you [allowed that](#dragging-files-over-the-edge). The pointer may cross for a moment, and comes back when you let go. For that, a computer
that is allowed `be-controlled` must be connected: without it, what you let go at the edge can hang on the pointer until the
next click. On sway, labwc, KDE Plasma 5 and the like the pointer does not cross while a mouse button is held.

On sway, labwc and the like you can click, scroll and drag at an edge that leads to another computer, as at any other. On Hyprland
a click there counts when you let go, for what lies there then, and what you drag from there comes in one jump. The wheel does nothing there while a button is held.
A launcher that was open when the pointer left gets your keys again when the mouse is over it. Tried on 0.57.2 in a test without a real screen. On KDE Plasma
5.27 the first click there only opens the edge for half a second, and the next one arrives. The pointer
also goes over while a program covers the whole screen, unless it is a lock screen that uses the desktop's own lock. If a screen
is plugged in on sway while the pointer is away, it comes home, but sway gives the keys to the new, empty workspace until you click.

On KDE Plasma 6 the pointer goes over the edge with a file, a text or a window. When you let go, it comes back, and what you dragged is let go at the edge of this
computer. That needs such a computer as well. Without it a file or a text stays on the pointer: Escape frees it.

To cross only while a key is held, set `"crossModifier"` in the `kvm` part of `config.json` to
`control`, `alt`, `shift` or `super`, and restart Weave. On sway, labwc, KDE Plasma 5 and the like, what you type while the pointer lies at the edge
then goes nowhere: the desktop says only to who has the keyboard whether that key is held.

Command and Ctrl do the same, but they lie in different places on the keyboards of a Mac and a PC. So Command+C from a Mac arrives here as the Super or
Windows key, and copies nothing. Turn on "Command works as Ctrl" on the page of the Mac ("Ctrl works as Command" on the page of a PC), or type
`deskweave allow <device> swap-control`. Then the two keys change places in what that computer types here, left and right each. It is off
at first: in a terminal, Command+C then stops a program, as Ctrl+C does. The keyboard of this computer stays as it is.

## For administrators: locking features off

Create this file as root. Weave reads it when it starts, so restart it after a change.

- Linux: `/etc/deskweave/policy.json`
- macOS: `/Library/Application Support/Deskweave/policy.json`
- Windows: no file, but a list in the registry, with one id in each line: the value `Off` (`REG_MULTI_SZ`) in
  `HKEY_LOCAL_MACHINE\SOFTWARE\Policies\deskweave`. Nothing else may be in that key, else every feature is turned off.
  What is said below about the file and its folder does not count there.

```json
{ "off": ["kvm-receive", "clipboard-images"] }
```

- The file and its folder must belong to root, and nobody else may be able to write to them
  (`chmod 755` for the folder, `644` for the file). Everybody must be able to read them. Access
  lists (ACLs) on macOS are not checked.
- The folder that contains `Deskweave` or `deskweave` must be writable by root only, as it is by
  default on Linux. Otherwise somebody could move the whole folder away.
- `clipboard` locks the clipboard both ways, `clipboard-images` the images both ways. To lock one way, name its id, for example
  `clipboard-send`: then nothing that is copied here leaves this computer through Weave's clipboard.
- An id that this version does not know is ignored, with a warning in the log. So check the result
  with `deskweave features`: it must say `locked off` for this id or its word.
- **If the file is there but something is wrong with it, every feature is turned off.** The log
  says why. The same happens if others can write to the folder.
- The choices of the user are not changed. They count again when the lock is gone. What is locked
  can be taken away from a device, but not allowed.

A policy binds the installed program. Somebody who may run other programs can run another build of
Weave, or start this one in a sandbox that hides the file, unless you also control which
programs may run.

## Seeing the screen of another computer

**This is being built** (`docs/plan/11-screen.md`). The finished programs do not have it. A build with `--features screen`
asks and answers, and shows the picture if the program `deskweave-media` lies beside `deskweaved`. It has two more words, for computers:

| Word and id | What it allows |
|---|---|
| `screen-look` | that computer may ask to see **your** screen |
| `screen-show` | this computer may ask to see **its** screen |

- Nobody sees anything because of these words alone. Somebody at the computer that is seen has to answer: "Once", "Always" or "No".
  After "Always" the same computer is not asked about again.
- "Always" is only an answer in the app. No command sets it or answers. The page of the computer shows it and can take it away. It is
  also gone when you take away `screen-look`, unpair the computer or turn everything off for now, and when an administrator locks `screen-look`.
- While the question is open, no other computer uses the mouse or keyboard here.
- While somebody sees the screen, the icon says who and since when, and ends it. Without the icon the app says so, and has to stay open.
- In the app: "See its screen" on the page of the other computer asks there. Until it answers, the map shows an eye and "Waits for an answer"
  on the screen of that computer, and "Cancel" stands above it. The answer counts only half a second after the question is
  drawn, so that nobody says yes to something that has just come up. While somebody sees this screen, every page says who, with "Stop",
  and on the map a small picture of this screen stands in the other one. If the app is the only sign, closing it asks once.
- "Stop" means "not now": "Always" is over for that computer, too, and it is asked about again the next time. When the other side
  closes its view, or the connection is lost, "Always" stays.
- After a no or a stop, that computer can ask again in a minute, and then twice as long each time, up to an hour. If nobody answered,
  it is at most five minutes, unless a no before has made it longer.

- All of the picture is seen, as large as the view has room, and it keeps its shape: in full screen it reaches the edges, also when that
  screen has fewer dots than this one. At first it is about as large as it is for a person over there. The magnifying glass in the bar
  shows it dot for dot, and back; it is there whenever the two differ.
- With several screens the one who looks can go from one to the next, with the small screens in the bar above the picture. This works on
  Windows, on a Mac, and with X11, sway, Hyprland and labwc. On those last three a turned screen is not among them. The question is the
  same, and one yes counts for all of them; "MacBook sees all 3 screens" stands here while somebody looks. GNOME and KDE show the one that
  you pick in the question of the desktop.

## Leaving features out of the program

Every feature belongs to a Cargo feature, so a build can leave it out and be smaller:

```sh
cargo build --release -p deskweave --no-default-features --features mdns,clipboard
```

| Cargo feature | Contains |
|---|---|
| `mdns` | `mdns` |
| `clipboard` | `clipboard-receive`, `clipboard-send`, `clipboard-images-receive`, `clipboard-images-send` |
| `files` | `files-receive`, `files-send` |
| `kvm` | `kvm-receive`, `kvm-send`, `swap-control` |
| `drag` | `files-drag`; needs `files` and `kvm`, and on Linux `kvm-portal` |
| `kvm-portal` | control of GNOME and KDE on Wayland; needs `kvm` |
| `notifications` | `notifications-receive` |
| `icon` | `icon`, `arrivals` |
| `screen` | `screen-look`, `screen-show`; needs `icon`. Not in the finished programs yet, see above |
