# Turning features on and off

`deskweave features` lists every feature and its state. `deskweave feature on <id>` and
`deskweave feature off <id>` change it, at once and for good. No restart is needed.

| Id | What it does | On a new install |
|---|---|---|
| `mdns` | finds other devices on networks that filter broadcasts | on |
| `clipboard` | shares copied text | off |
| `clipboard-images` | shares copied images; needs `clipboard` | off |
| `files-receive` | receives files, links and texts that a paired device shares with this computer | off |
| `files-send` | sends files and links that you choose to a paired device | off |
| `kvm-receive` | lets a paired computer control the mouse and keyboard here | off |
| `kvm-send` | moves the mouse and keyboard here over to a paired computer (Linux) | off |
| `notifications-receive` | receives the notifications of your phones | off |

A feature that is off opens no connection, uses no processor time, does not touch your clipboard,
mouse or keyboard, and gives its memory back. One exception: if you turn off only
`clipboard-images`, the last image stays on your clipboard until you copy something else.

| State | Meaning |
|---|---|
| `on`, `off` | as you set it |
| `off (needs clipboard)` | you turned it on, but what it needs is off or locked |
| `locked off` | your administrator turned it off |
| `not built in` | this program was built without it |

## Receiving files

`deskweave feature on files-receive` turns it on. Then share something with this computer in the
KDE Connect app of your phone, or on another computer.

- Files go to your Downloads folder, or to the one you choose with `deskweave files folder <path>`.
  If that folder is gone (a drive that is unplugged), they go to Downloads meanwhile.
- **Nothing is ever opened by itself**, and nothing pops up yet. `deskweave files` lists what came.
- A file never replaces another one: the second `photo.jpg` becomes `photo 2.jpg`.
- Links and texts are also copied to your clipboard while `clipboard` is on. `deskweave files text`
  prints the last text.
- `deskweave files cancel <number>` stops it, and all else that this device is sending
  now. The incomplete file is deleted.
- "Size unknown" means that the sender did not say how large the file is, so it may be incomplete.
- About 100 MB of the disk always stay free. A file that needs more is refused.

## Sending files

`deskweave feature on files-send` turns it on. Then:

```sh
deskweave send "My phone" photo.jpg notes.pdf https://example.org/
```

- The device is its name, its ID, or the start of its ID. It must be paired and connected.
- What starts with `http://` or `https://` is a link. After `--`, everything is a file.
- If one file is missing, or is a folder, nothing at all is sent. Folders cannot be sent yet.
- **"Sent" means that all bytes left this computer.** The other device does not confirm that it has
  saved them.
- Ctrl-C ends only the display. `deskweave files` shows what is going on, and
  `deskweave files cancel <number>` stops it. With `--no-wait`, the command returns at once.
- One selection after the other goes to a device; up to 16 more wait. If a file fails, those behind
  it in the same selection are not sent.
- On Linux, each paired device also gets an entry `Send to <name> (Deskweave)` in Files (under
  Scripts), Caja (Scripts), Nemo and Dolphin, if they are installed. Turning the feature off removes
  the entries. Only files with the line `# Made by Deskweave` are ever changed or removed. An error
  is not shown there; `deskweave files` lists transfers that failed.
- "... did not fetch the file": a firewall on this computer may block `deskweaved`, or receiving
  files is off on the other device.

## The notifications of your phone

`deskweave notifications receive on` turns it on. In the KDE Connect app on the phone, allow
"Notification sync".

On Linux each new one pops up on the desktop, with its icon and its buttons. If the desktop has a
field for replies (KDE Plasma has one, GNOME does not), you can reply there. Closing a pop-up
changes nothing on the phone. On a Mac nothing pops up yet; use the commands there. They work on
both:

- `deskweave notifications` lists them, the newest first, each with a number.
- `deskweave notifications dismiss <number>` takes one away, on the phone too if the phone allows it.
- `deskweave notifications action <number> <button>` presses its button 1, 2 or 3.
  If it has changed since you listed it, nothing is sent: list it again.
- `deskweave notifications reply <number>` sends the text that you type as a reply.

Good to know:

- What the notifications say is kept in memory only, at most 50 for each device, and is never
  written to a file or a log. Turning it off, or unpairing the phone, forgets them at once. Their
  icons are files in Deskweave's runtime folder, and go with them. Icons can be missing for what
  the phone showed before you turned this on.
- What the lock screen shows is a setting of your desktop.
- `deskweave notifications` says after `pop-ups:` if they do not work, and why.
- Many at once: each device can show 5 pop-ups and then one each second. The others are in the list.
- When only a detail changes, like the progress of a download, the pop-up on screen changes too.
  GNOME would show it as a new one each time, so there it keeps the old text until there is real
  news. The list always has the newest.
- If you press a button on a pop-up that is not up to date any more, nothing is sent. The current
  one pops up, and you can decide on that one.
- While it is off here, **the phone still sends every notification to this computer**, which throws
  it away. If you do not want that, turn off "Notification sync" in the app.

## When a setting cannot be saved

If the setting cannot be saved, turning off still works, with a warning that the feature will be
on again after a restart. Turning on fails.

If a copied image does not arrive, look at `deskweave clipboard` on both computers. It says if images
are off on that computer. On the computer that sent the image, it says after 30 seconds if the image
was not fetched.

An image or a file is fetched from the computer that sends it. If a firewall there blocks incoming
connections, it does not arrive. Text, pairing, and mouse and keyboard still work if that computer
made the connection. Deskweave does not change firewall settings and does not go around them: only
the owner or administrator of the computer can allow `deskweaved`. After that, type
`deskweave refresh` there: the computers then look for each other again.

## Using one mouse and keyboard for two computers

1. Pair the two computers.
2. On the computer that you want to drive: `deskweave kvm receive on`.
3. On the computer with the mouse: `deskweave kvm place <device> right` (or `left`, `top`,
   `bottom`), where `<device>` is the name of the other one. Then `deskweave kvm send on`.

Push the pointer against that edge for a moment, and it goes over. Push it back the same way, or:

| Keys | What they do |
|---|---|
| Right Alt twice, quickly | the pointer comes back |
| Ctrl+Alt+Super+Esc | the pointer comes back, and `kvm-send` is turned off. On the computer that is driven it only ends that; `kvm-receive` stays on |
| Scroll Lock | the pointer stays on the computer where it is; again: it is free |

The first time after each start, a pop-up on Linux says where the pointer is and how it comes back.

On Wayland, Scroll Lock works only while the pointer is on the other computer.

Touchpad gestures with three or four fingers always act on the computer with the touchpad: the
desktop does not pass them on. GNOME and KDE ask for permission each time `kvm send` is turned on or
Deskweave starts.

To cross only while a key is held, set `"crossModifier"` in the `kvm` part of `config.json` to
`control`, `alt`, `shift` or `super`, and restart Deskweave.

## For administrators: locking features off

Create this file as root. Deskweave reads it when it starts, so restart it after a change.

- Linux: `/etc/deskweave/policy.json`
- macOS: `/Library/Application Support/Deskweave/policy.json`

```json
{ "off": ["kvm-receive", "clipboard-images"] }
```

- The file and its folder must belong to root, and nobody else may be able to write to them
  (`chmod 755` for the folder, `644` for the file). Everybody must be able to read them. Access
  lists (ACLs) on macOS are not checked.
- The folder that contains `Deskweave` or `deskweave` must be writable by root only, as it is by
  default on Linux. Otherwise somebody could move the whole folder away.
- An id that this version does not know is ignored, with a warning in the log. So check the result
  with `deskweave features`: it must say `locked off`.
- **If the file is there but something is wrong with it, every feature is turned off.** The log
  says why. The same happens if others can write to the folder.
- The user's own settings are not changed. They count again when the lock is gone.

A policy binds the installed program. Somebody who may run other programs can run another build of
Deskweave, or start this one in a sandbox that hides the file, unless you also control which
programs may run.

## Leaving features out of the program

Every feature belongs to a Cargo feature, so a build can leave it out and be smaller:

```sh
cargo build --release -p deskweave --no-default-features --features mdns,clipboard
```

| Cargo feature | Contains |
|---|---|
| `mdns` | `mdns` |
| `clipboard` | `clipboard`, `clipboard-images` |
| `files` | `files-receive`, `files-send` |
| `kvm` | `kvm-receive`, `kvm-send` |
| `kvm-portal` | control of GNOME and KDE on Wayland; needs `kvm` |
| `notifications` | `notifications-receive` |
