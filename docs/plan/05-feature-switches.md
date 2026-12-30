# 05: Feature switches

> **History.** [05c](05c-choice-per-device.md) replaced the switch for each feature: what a device may use is chosen for
> each paired device. Only `mdns`, `icon` and `arrivals` still have a switch. Leaving features out of a build and the policy of an
> administrator count as they stand here. `input-event` and `input-emulation` in the tables are gone since
> [04g](04g-own-capture-everywhere.md).

Revision 3, after two rounds of gate 0.

## Goal

Every feature can be turned off in three places:

| Layer | Who sets it | What it saves |
|---|---|---|
| **Build** (Cargo feature) | whoever builds or packages | binary size, code memory, dependencies |
| **Runtime switch** (`config.json`, CLI, later the settings window) | the user | CPU, allocated memory, sockets, tasks |
| **Policy** (a system file only an administrator can write) | an administrator | locks a feature off; the user cannot turn it on |

The official builds include every feature. A user who never turns on mouse sharing pays nothing
for it at runtime. A packager who leaves it out of the build saves its size too.

Two PRs, one after the other, because both change `daemon.rs`:
- **05a:** the build layer.
- **05b:** the table, the runtime switches, the CLI and the policy.

## The feature list

One table in code, `crates/deskweave/src/features.rs`, always built. It is the only place a
feature is declared. Each entry has an id, its Cargo feature, its default, what it needs, and the
packet types it adds to the incoming and to the outgoing capability list.

| Id | Cargo feature | Default | Needs | Added in |
|---|---|---|---|---|
| `mdns` | `mdns` | **on** | | 02b |
| `clipboard` | `clipboard` | off | | 03 |
| `clipboard-images` | `clipboard` | off | `clipboard` | 03b |
| `kvm-receive` | `kvm` | off | | 04a |

- 04b adds the row `kvm-send`, with the Cargo feature `kvm`. Later plans add theirs.
- `mdns` stays on by default, as it is today: without it, computers do not find each other on
  networks that filter broadcasts. It is the only exception to "off by default".
- `kvm-portal` is a Cargo feature only (the GNOME and KDE portal stack: `zbus` and `reis`). It has no
  switch and no row in the table.
- `clipboard-images` has a switch and can be locked, but no Cargo feature of its own: it adds no
  dependency on Linux and runs through every clipboard backend. Review this in plan 07.
- The core cannot be switched off: identity, discovery broadcast, links, pairing and the control
  socket. Payload transfer is built when a feature that uses it is built.

## 05a: build layer

### Cargo features

```toml
default = ["full"]
full = ["mdns", "clipboard", "kvm", "kvm-portal"]
kvm-portal = ["kvm", "input-emulation/libei"]
```

| Owner | Dependencies |
|---|---|
| `mdns` | `simple-dns` |
| `clipboard` | the Wayland protocol crates, the `objc2` crates, `x11rb/xfixes` |
| `kvm` | `input-event`, `input-emulation` with `wlroots`, `x11rb/xtest`, `x11rb/randr` |
| `clipboard` and `kvm` | `x11rb`, `wayland-client` |
| `kvm-portal` | `input-emulation/libei` (does nothing on macOS) |
| core | everything else, including `socket2`, `if-addrs`, `libc` and `ring` |

The dependency lines become `optional = true` in every target table, and lose their `wlroots`,
`libei`, `xfixes`, `xtest` and `randr` features; the Cargo features above add them back.
`input-event` pulls in `reis` in every Linux `kvm` build, with or without the portal.

### Moving code, so that a feature is one `mod` line

- `ClipboardController` moves from `daemon.rs` to `clipboard/controller.rs`.
- The KVM parts of the daemon's main loop move into `kvm/`, as one task with its own loop. The
  daemon sends it events and commands, and at shutdown asks it to stop and waits for it.
- **That task runs whenever `kvm` is built and not locked, also while receiving is off.** It
  holds each link's lane keys, sequence number and replay window, which exist once per link.
  Turning receiving off ends the sessions and closes the socket and the backend, as 04a does,
  but keeps this table. Losing it would break open links; rebuilding it would reuse nonces.
- `mdns` becomes a handle that can be stopped. Stopping it sends the goodbye.
- `RawLaneKeys` and the TLS key export move behind `kvm`. A link carries no lane keys without it.
- Config types and the control protocol are always built, so a small build keeps the settings it
  does not know what to do with.
- `#[cfg]` is used on `mod` lines, at the few call sites in the core, and for the portal inside
  `kvm/wayland.rs`. A feature that is not
  built answers its command with `feature '<id>' is not built into this program`.
- Without `kvm-portal`, a GNOME or KDE Wayland session reports backend `none` with the reason
  `this program was built without portal support`. It never falls back to X11.

### Capability lists

They hold the packet types of every feature that is **built and not locked by policy**, and whose
needs are too, switched on or not. `kdeconnect.ping` is always in both, so neither is ever empty
(KDE Connect ignores empty lists).

KDE Connect does the same: it lists every installed plugin, enabled or not
(`core/pluginloader.cpp`, `incomingCapabilities`). A peer learns the lists only when a link
starts, so this is what makes a switch work at once on open links. Packets for a feature that is
off are dropped with a `debug` log, as now.

### CI

- Lint job: `cargo hack clippy -p deskweave --locked --feature-powerset --exclude-features
  default,full --all-targets -- -D warnings`, with a pinned `cargo-hack`. Four features give at
  most 16 runs of our own crates; the dependencies are cached. The macOS job runs it too, without
  `kvm-portal`, which changes nothing there.
- `tests/payload.rs` and `tests/clipboard.rs` are gated on `clipboard`, `tests/kvm.rs` on `kvm`.
  `lifecycle.rs` and `pairing.rs` also run on the minimal build.
- Budget: a new row for the size and idle memory of the **minimal build**
  (`--no-default-features`), built in its own target folder so that it never replaces the
  official binaries.

## 05b: runtime layer

- **One gate.** `Features` decides whether a feature runs:
  `built && switched on && not locked && everything it needs runs`. Start-up, the old commands
  (`clipboard`, `kvm`) and the new ones all go through it. Nothing else reads the switches.
- **Each switch is stored on its own**, in the section it has now (`clipboard.sync`,
  `clipboard.images`, `kvm.receive`, `mdns`). Turning `clipboard` off leaves the images switch as
  the user set it, and they come back with it.
- **The policy never changes the config.** The daemon keeps the stored config apart from what is
  in effect. Controllers get and report effective values; saving always starts from the stored
  ones. Today `ClipboardController::config()` is both, and would save a locked `sync` as off.
- **CLI:**
  - `deskweave features` lists every feature as `on`, `off`, `off (needs clipboard)`,
    `locked off` or `not built in`.
  - `deskweave feature on <id>` and `deskweave feature off <id>`.
  - Turning a feature on also turns on what it needs, and says so. If something it needs is
    locked or not built, it fails and changes nothing.
  - The existing commands keep working, and change only their own switch.
- **Control commands** (the settings window, plan 06, will use both):
  - `features` returns `{"features": [{"id", "on", "state", "needs"}]}`. `on` is the user's
    switch, `state` is `on`, `off`, `needs`, `locked` or `not-built`, and `needs` is a list of ids.
  - `feature` with `{"id", "on"}` returns the same list, after the change.
  - Errors: `BadState` for locked or not built, `NotFound` for an unknown id.
- **Turning a feature off:**
  - stops its tasks and waits for them, closes its sockets and drops its backends before the
    command answers. This includes image transfers and the Wayland clipboard's write tasks
    (`clipboard/wayland.rs`), which are not tracked today. The exception is a backend that is
    still opening: the desktop's permission dialog cannot be called back, so its result is thrown
    away when it comes, as 04a does;
  - works even if the config cannot be saved. The answer is then a success with
    `"warning": "..."`, which says that the feature will be on again after a restart. `clipboard`
    and `kvm` do the same (today they answer with an error);
  - ends with `malloc_trim(0)` on glibc, so that the freed memory really goes back to the system.
    This is one `unsafe` call, allowed here, with a `SAFETY` comment.

## 05b: policy layer

- **Where:** `/etc/deskweave/policy.json` on Linux,
  `/Library/Application Support/Deskweave/policy.json` on macOS.
- **Format:** `{"off": ["<id>", ...]}`. Unknown ids are ignored with a `warn`, so that one policy
  works for several versions.
- **Read once, at start-up.** A changed policy applies when the daemon starts next: at the next
  login, or when the administrator restarts it.
- **It fails closed.** The folder is checked first, then the file:

  | Found | Result |
  |---|---|
  | no folder | everything allowed |
  | an untrusted folder | **every** feature locked off |
  | a trusted folder without the file (`lstat` finds no entry at all) | everything allowed |
  | a trusted, valid file | as written |
  | anything else: a dangling link, unreadable, untrusted, not JSON, another key | **every** feature locked off |

  When everything is locked, one `error` log says why.
- **Trusted** means owned by root and not writable by group or others. The file is opened once,
  and `fstat` on that descriptor must also show a regular file. The folder counts because a user
  who can write to it could simply move the file away. macOS ACLs are not checked; this is
  documented.
- **For tests:** `DESKWEAVE_POLICY_FILE` names another file. It and its folder are then
  expected to belong to the current user. It exists only in debug builds
  (`cfg(debug_assertions)`), because any user can set an environment variable.
- `deskweave feature on` for a locked feature fails with
  `feature '<id>' is turned off by your administrator`.
- **What a policy can promise** goes into the documentation: it binds the installed program. A
  user who may run other programs can run another build of Deskweave, unless the administrator
  also controls which programs may run.

## Port from TwinDesk

At commit `1004343`:
- `shared/test/lazy-features.js` and `shared/test/modules.js`;
- the module registry: `shared/modules.js`, `shared/modload.js`, `shared/ui-modules.js`.

Each case is `ported` or `n/a` with a reason. TwinDesk has no build layer or policy layer; those
parts are Deskweave's own.

## Tests

- **05a:**
  - The minimal build advertises only the core packet types, pairs, and answers `clipboard` and
    `kvm` with "not built into this program".
  - It keeps the settings of features it does not have.
  - An existing config without an `mdns` key still has mDNS on.
- **05b, unit:**
  - the gate, as a table: built, switched on, locked, needs;
  - turning on brings what is needed; a locked need fails and changes nothing;
  - turning `clipboard` off and on again keeps the images choice;
  - policy parsing and every row of the "fails closed" table;
  - trust: wrong owner, writable by group, a link to an untrusted file.
- **05b, integration:**
  - Turning `clipboard` on over an open link works without a reconnect.
  - Turning `kvm-receive` off and on over an open link: the lane still works, and its numbers go
    on where they stopped.
  - After one warm-up, ten rounds of turning `clipboard` on and off end with the same threads and
    file descriptors, and at most 64 KiB more allocated memory (`RssAnon`, Linux).
  - Locked by policy: `feature on`, `clipboard sync on` and `"sync": true` in the config all
    leave it off, and `features` says `locked off`.
  - Turning a feature off with an unwritable config works and says so.

## Documents to change

- `docs/architecture.md` section 5: `mdns` is on by default, and payload transfer is not core.
- `AGENTS.md`: "a Cargo feature" instead of "its own", and the `mdns` exception.
- `docs/protocol.md`: what the capability lists hold.
- `docs/plan/04b-kvm-capture-linux.md`: a "Feature switch" section. `input-capture` becomes
  optional and belongs to `kvm`; its `libei` belongs to `kvm-portal`.
- User documentation for the policy file.

## Rule for every later plan

Each plan has a "Feature switch" section: the id, the Cargo feature, what it needs, its packet
types, what turning it off stops and frees, and its budget line.

## Done when

- [ ] `features.rs` lists every feature, and nothing else declares one.
- [ ] Every combination of Cargo features passes clippy, on Linux and macOS.
- [ ] `deskweave features` and `deskweave feature on|off` work, and turning a feature off frees
      what it used.
- [ ] The policy locks features off on Linux and macOS, and fails closed.
- [ ] The budget report has a row for the minimal build.
