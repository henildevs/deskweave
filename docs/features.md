# Turning features on and off

`deskweave features` lists every feature and its state. `deskweave feature on <id>` and
`deskweave feature off <id>` change it, at once and for good. No restart is needed.

| Id | What it does | On a new install |
|---|---|---|
| `mdns` | finds other devices on networks that filter broadcasts | on |
| `clipboard` | shares copied text | off |
| `clipboard-images` | shares copied images; needs `clipboard` | off |
| `kvm-receive` | lets a paired computer control the mouse and keyboard here | off |

A feature that is off opens no connection, uses no processor time, does not touch your clipboard,
mouse or keyboard, and gives its memory back. One exception: if you turn off only
`clipboard-images`, the last image stays on your clipboard until you copy something else.

| State | Meaning |
|---|---|
| `on`, `off` | as you set it |
| `off (needs clipboard)` | you turned it on, but what it needs is off or locked |
| `locked off` | your administrator turned it off |
| `not built in` | this program was built without it |

If the setting cannot be saved, turning off still works, with a warning that the feature will be
on again after a restart. Turning on fails.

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
| `kvm` | `kvm-receive` |
| `kvm-portal` | control of GNOME and KDE on Wayland; needs `kvm` |
