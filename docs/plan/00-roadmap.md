# Roadmap

One milestone at a time. Each gets a detailed plan file (`NN-<slug>.md`) and one GitHub issue
just before work starts. Large milestones may be split into several numbered plans. This page
says what each milestone covers and where its TwinDesk reference is; the detailed plan is the
contract.

**The order now** (30 December 2026; it began with issue #67). The milestones keep their numbers.

Done, and in the releases up to 0.3.1: mouse and keyboard (04), clipboard (03), files (07, 22), the app (06, and 21 but for some
small things of 21f), the first release for Mac and Linux (18a), and Windows (19) since 0.2.0, all but dragging files from there
(19j). Done, but in no release yet: connecting with a number (23).

1. **Screen sharing** (11). In work, and in no release yet. First only looking.
2. **Three or more devices** (15): common on a desk.
3. **The rest, in the order of this page:** 09, 10, 12, 13, and 08c and 08d at the end: Weave is first of
   all for computers, and it was getting too phone-centric.
4. **Only when users ask for them:** 14, 16, 17. They are large, and mouse, clipboard, files and screens do not need them.

Automatic updates (20) stay later, without a plan yet.

TwinDesk paths are at commit `1004343` (see `../twindesk-reference.md`). "Tests" are files in
TwinDesk's `shared/test/` unless a path is given.

## Foundations

### 01 Foundation, workspace, daemon skeleton, control socket, CI and budgets
The daemon starts, holds one control socket, answers `status` and `shutdown`, and is measured
in CI on Linux and Intel macOS.
- Behaviour: `docs/local-api.md` (the role our control socket takes over), `shared/watchdog.js`
- Tests: `lazy-features.js` (as a rule), `watchdog.js` (only "a sleeping computer is not a stall")

### 02 Connecting, identity, discovery and pairing
Device ID and certificate, UDP and mDNS discovery, the TLS connection, pairing with the
verification code, the trust store, abuse limits. Interop with stock KDE Connect. Two computers with Weave
pair with a number instead (23).
- Behaviour: `linux/discovery.js`, `linux/identity.js`, `linux/hostpair.js`, `linux/link.js`,
  `shared/protocol.js` (`hello`, `welcome`, `pair.*`), `SECURITY.md`,
  `docs/guide/privacy-and-security.md`
- Tests: `pairfail.js`, `pairlimit.js`, `pairsync.js`, `consent.test.js`, `peer-kvm-auth.js`,
  `link-memory.test.js`

### 02b Network changes, every interface, mDNS
Announce on every IPv4 interface's broadcast address, announce again when the network
changes, rank interfaces, and decide mDNS without a second thread.
- Behaviour: `linux/discovery.js`, `shared/lanaddrs.js`, KDE Connect
  `core/backends/lan/lanlinkprovider.cpp` (`broadcastUdpDiscoveryPacket`, network changes)
- Tests: `lanaddrs.js`, `linux-iface-rank.js`, `netlink-fallback.js`, `netlink-regressions.js`,
  `request-timeout.js`

### 02c Real KDE Connect Android app in an emulator
CI runs KDE Connect 1.37.6 from F-Droid in an AOSP emulator without Google services (the stand-in
for LineageOS) and checks connect, pairing both ways, ping both ways, restart and unpair.
- Behaviour: KDE Connect Android; `scripts/interop-kdeconnect.sh` (desktop side)

### 03 Clipboard, text
Text both ways, computers and phone (`kdeconnect.clipboard`, `.connect`), from the
operating system's clipboard events. Plan: `03-clipboard-text.md`.

### 03b Clipboard images, and payload transfers
Images between computers with `kdeconnect.clipboard.file` and KDE Connect's payload transfer
(the TLS side connection on ports 1739-1764), which plan 07 (files) reuses.
- Behaviour: `linux/clip.js`, `linux/x11clip.js`, `linux/wlclip.js`, `linux/fclip.js`,
  `linux/ui-clipboard.js`
- Tests: `clipsync.js`, `clipimage.js`, `clippoll.js`, `clipqueue.js`, `cliprecent.js`,
  `clipact.js`, `eclip.js`, `x11clip.js`, `wlclip.js`, `mac-clipboard-queue.js`,
  `mac-clipboard-repeat.js`, `imgsize.js`

## Computers as one desk

### 04 Mouse and keyboard (KVM)
Parts: 04a, 04b, 04c, 04d, 04e, 04f

Split into 04a (receiving side and the wire, `04a-kvm-receive.md`), 04b (capture on Linux:
X11 barriers, InputCapture portal, layer-shell; layout and edge rules) and 04c (macOS capture on
its own run-loop thread, cursor, permissions, signing). 04d (the way back from a driven Mac, easier
crossing, `04d-way-back-from-a-mac.md`) comes before 04c. 04e (`04e-own-capture.md`) is our own capture on Wayland instead of
the library `input-capture`: a held window stays at home, and part 2 of 07c gets what it needs.
04f (`04f-own-driven.md`): a Linux computer on Wayland is controlled without `input-emulation`; 04g (`04g-own-capture-everywhere.md`) does the same for
the edges on KDE, sway and the like, and removes the rest of Lan Mouse.
Screen layout, crossing edges, the fast input lane, key mapping between Linux and macOS,
emergency return, cursor lock, releasing keys on disconnect.
- Behaviour: `linux/kvm.js`, `linux/remote-input.js`, `linux/pointeraccel.js`,
  `linux/inputmethod.js`, `native/tdfast/src/*.rs`, `docs/protocol.md` (input lane),
  `docs/guide/getting-started.md`
- Tests: `kvm-edges.js`, `kvm-geom.js`, `kvm-moves.js`, `kvm-silence-home.js`,
  `kvm-map-identify.js`, `crossing-all-platforms.js`, `crossing-modifier-settings.js`,
  `cursorlock.js`, `emergency-return.js`, `emergency-shortcut-settings.js`, `inputlane.js`,
  `inputlane-kvm.js`, `inputlane-protocol.js`, `inputlane-vectors.json`, `tdfast-interop.js`,
  `native/tdfast/tests/vectors.rs`, `keylayout.js`, `keylayout-regressions.js`, `modmap.js`,
  `jumpkeys.test.js`, `wheelscale.js`, `pointeraccel.js`, `pinch.js`, `linux-input-kinds.js`,
  `linux-input-stale.js`, `linux-remote-input-mods.js`, `layout.js`, `layout-world.js`,
  `layout-api.js`, `layout-whole.test.js`, `movebench.js`

### 05 Feature switches
Parts: 05a, 05b, 05c, 05d

Every feature can be left out of the build, switched off by the user, or locked off by an
administrator's policy file (`05-feature-switches.md`). Comes right after 04a, before 04b.
X11 input capture, which was 05, is now part of 04b. 05c gives each paired device its own choice of
features, and 05d shows only what fits the user's devices (`05c-choice-per-device.md`).
- Behaviour: `shared/modules.js`, `shared/modload.js`, `shared/ui-modules.js` (module registry),
  `shared/consent.js`, `shared/sidebar-model.js`
- Tests: `lazy-features.js`, `modules.js`, `consent.test.js`, `sidebar-model.js` (the kinds of devices)

### 06 App and icon, settings, autostart
Parts: 06a, 06b, 06c, 06d

The `deskweave-ui` binary (Slint): connecting (its pages are those of 23 now), a map of all screens, one side for the open device, files, the
settings; the icon in the panel; starting at login. Split into 06a (what the daemon needs for it), 06b (the window),
06c (files, clipboard and messages in it) and 06d (icon, login, pop-up). Plan: `06-window.md`. The icon in the menu bar
of a Mac came with 18b.
- Behaviour: `linux/ui-*.js`, `linux/autostart.js`, `linux/settings.js`, `linux/store.js`,
  `docs/guide/getting-started.md`
- Tests: `traymenu.js`, `linux-autostart.js`, `modules.js`, `lazy-features.js`, `welcome.js`,
  `intro.js`, `sidebar-model.js`, `atomicfile.js`

### 21 The app tells how things are
Parts: 21a, 21b, 21c, 21d, 21e, 21f, 21g, 21h, 21i, 21j, 21k

What Weave knows stands where people look: on the map (21a). Connecting leads to the first crossing (21b), computers come back alone (21c), files say
when they are there (21d), nobody goes over by accident (21e), and small things (21f). Plan: `21-the-app-tells.md`. It has no reference in TwinDesk.

### 22 Files arrive
Parts: 22a, 22b, 22c, 22d

"Arrived" is said only when the other computer has the file (22a, 22b), and between two Weaves files go on by themselves after a break (22c, 22d).
Plan: `22-files-arrive.md`. It has no reference in TwinDesk.

### 23 Connecting, the new walk
Two computers connect with a number of four digits, and one of them sets up both. Phones pair by command only. Plan:
[`23-connect.md`](23-connect.md). It has no reference in TwinDesk.

### 07 Files
Parts: 07a, 07b, 07c, 07d

Split into 07a (receiving files, links and text), 07b (sending, and the file manager menus), 07c
(drag across the edge between computers) and 07d (whole folders, before 07c). Plans:
[07a and 07b](07-files.md), [07c](07c-drag.md), [07d](07d-folders.md).
Send and receive (`kdeconnect.share` and payload transfer), Send to, the receive folder, drag
across the edge between computers, progress and cancel.
- Behaviour: `linux/filedrop.js`, `linux/filerecv.js`, `linux/dragrecv.js`, `linux/sendto.js`,
  `linux/fm.js`, `docs/protocol.md` (fx2)
- Tests: `drop.js`, `drop-async.js`, `fastfile.js`, `fastfile-regressions.js`, `fx2.js`,
  `fx2-quit.js`, `fx2-welcome.js`, `files-fallback.js`, `file-shelf.js`,
  `filedrop-done-view.js`, `received.js`, `received-names.js`, `asked-send.js`,
  `zipstream.js`, `outbox.js`

### 08 Notifications of the phone
Parts: 08a, 08b

Split into 08a (list, dismiss, buttons and reply in the CLI) and 08b (pop-ups and icons). Plan:
`08-notifications.md`. 08c and 08d are at the end of this page.
- Behaviour: `linux/notifs.js`, `linux/phone.js`
- Tests: `notif-from-apps.js`, `notif-guard.js`, `notif-look.js`

### 09 Messages, calls and contacts
SMS and MMS conversations and replies, call alerts, contacts. Answering and ending calls
through ADB key events, since KDE Connect cannot.
- Behaviour: `linux/phone.js`, `linux/callaudio.js`, `linux/phone-link.js`
- Tests: `chats.js`, `phonechat.js`, `callpause.js`, `perphone.js`, `phone-info-caps.js`

## Phone through ADB

### 10 Phone screen, apps, camera and mic
Wireless-debugging pairing, the phone screen in a window, phone apps in their own windows,
phone camera as webcam (v4l2loopback), phone mic and sound. Media runs in `deskweave-media`.
- Behaviour: `linux/adb.js`, `linux/scrcpy.js`, `linux/phoneview*.js`, `linux/vcam.js`,
  `linux/android-keys.js`, `docs/android-peer.md`
- Tests: `adbtrack.js`, `usbadb.js`, `scrcpy-camera.js`, `vcam.js`, `phone-mic.js`,
  `cam-multi.test.js`, `appsize.js`

## Screens and sound between computers

### 11 Screen sharing and remote screen
Parts: 11a, 11b, 11c, 11d, 11e, 11f, 11f2, 11g, 11h, 11i, 11j

Seeing the screen of another computer, later also using it. Processes of their own, only while somebody
looks. The first version works in the local network only. Its plan must not rule out
connections over the internet later: it does not take for granted that both computers are in the same
network, or that a device is known by its local address. Building anything for the internet, such as a
server, is not part of it. Plan: [11-screen.md](11-screen.md).
- Behaviour: `linux/pcscreen.js`, `linux/screen.js`, `linux/monitor*.js`, `linux/peer.js`
- Tests: `screencodec.js`, `hevc-h264.test.js`, `hw-encoder.js`, `screen-pick.js`,
  `screen-ch.test.js`, `screen-viewers.test.js`, `viewer-metrics.js`,
  `viewer-zoom-detail.js`, `display-preview.js`, `linux-screen-detail.js`

### 12 Extended display
A virtual monitor on the sending computer, shown on the other: Mutter `RecordVirtual`, wlroots
headless outputs, a spare XRandR output on X11, `CGVirtualDisplay` on macOS.
- Behaviour: `linux/vdd.js`, `linux/monitor.js`, `linux/multi.js`
- Tests: `screen-place.test.js`, `layout-displays-empty.js`

### 13 Sound and microphone between computers
- Behaviour: `linux/sound.js`, `linux/a2dp.js`
- Tests: `sound-route.test.js`, `hub-audio-route.test.js`, `mic.js`

## Later

### 15 Three or more devices (mesh)
- Behaviour: `linux/mesh/`, `docs/mesh.md`, `docs/multi-device.md`, `docs/mesh-graph.md`
- Tests: `mesh-*.js`, `linux/mesh/test/`

### 18a The first release, for Mac and Linux
People see the name "Weave", the technical names stay `deskweave`. A `.deb` and an `.rpm` for Linux, one disk image for
macOS (Intel and Apple silicon), a release workflow that only the owner can publish with, a page for installing. Decided:
there will be no paid Apple account, so macOS warns at the first start, and the page says so. Plan: [`18a-release.md`](18a-release.md).
- Behaviour: `packaging/`, `.github/workflows/build-*.yml`
- Tests: `packaging.js`, `firewall-utf8.js`, `linux-firewalld-zones.js` (all n/a, see the plan)

### 18b More packaging
Everything else about packaging, and what the first release shows to be missing. The icon in the menu bar
of a Mac is there since 0.2.1, see `18b-mac-icon.md`.

### 18c Which computer went, and which is back
A pop-up on Linux and Windows. Plan: [`18c-comes-and-goes.md`](18c-comes-and-goes.md).

### 19 Windows
Parts: 19a, 19b, 19c, 19d, 19e, 19f1, 19f2, 19f3, 19g1, 19g2, 19g3, 19h0, 19h1, 19h2, 19h3, 19i, 19j

Windows 11, computers only: the same daemon, command and app. Windows 10 should work, but has no tests of its own. Plan, written after
tries on GitHub's Windows machines: [`19-windows.md`](19-windows.md). All but 19j is done. In this order:
- 19a: the core runs there (a named pipe as the control socket, private files, policy, network changes). 19b: CI and budgets.
- 19c: the window. 19d: icon beside the clock, pop-ups, starting at login.
- 19a3: a refused port 1716 no longer ends the daemon, on any system.
- 19e: clipboard. 19f1: files. 19f2: folders. 19f3: several files survive a short break of the link, on any system.
- 19g1 and 19g2: being driven; the switch appears when a hand at that computer takes over (19g2). 19g3: Caps Lock agrees on both computers, on any system.
- 19h0: one core for Mac and Windows. 19h1 to 19h3: driving others; turned on only when the mouse always comes home.
- 19i: installer, tried by CI, and in a release from 0.2.0 on. Unsigned at first, so Windows warns, and the page says so.
- 19j: dragging files over the edge. Open.

It never works over the lock screen, over the question for permission, or over programs that run as administrator, and
nothing is built to get around that.
- Behaviour: `windows/`, `windows-helper/`
- Tests: `windows/test`, `windows-helper/test` (all n/a, see the plan)

### 20 Automatic updates
Later. No plan yet.

## When users ask for it

Large, and nothing else needs them.

### 14 The other computer's apps in their own windows
- Behaviour: `linux/pcapps.js`, `linux/peerapps.js`, `linux/apps.js`, `linux/desktopapps.js`
- Tests: `appinfo.js`, `app-panel.js`, `appstart.js`, `appturn.js`, `movewin.js`, `sysapps.js`

### 16 Shared folders, terminal, ReZume
- Behaviour: `linux/smb.js`, `linux/sshd.js`, `linux/terminal.js`, `docs/rezume.md`
- Tests: `smb-*.js`, `sshd-*.js`, `terminal-ask.test.js`, `rezume*.js`, `foldershare-*.js`

### 17 Browser page for iPhone and others
- Behaviour: `linux/web.js`, `web/`
- Tests: `web-i18n.js`, `web-usbc.js`. This milestone uses Playwright.

## At the end

Both plans are written and stay as they are. The reason for their place is at the top of this page.

### 08c This computer's notifications on other devices
Linux only. Plan: `08-notifications.md`.
- Behaviour: `linux/notifs.js`
- Tests: `notif-from-apps.js`, `notif-guard.js`

### 08d Small phone features
Plan: `08d-phone-features.md`. 08d1 (battery, ring, ping), 08d2 (the phone controls the players of a
Linux computer), 08d3 (the phone starts commands from a list) and 08d4 (phone as touchpad and
presenter). Proposed to leave out, with reasons in the plan: disconnect alerts, the phone's players
from here, system volume, a keyboard on the phone, locking, keep awake and Wake-on-LAN.
- Behaviour: `linux/phone.js`, `linux/wake.js`, `linux/system.js`, `shared/battery-alerts.js`,
  `shared/pcnow.js`, `shared/mpris.js`, `shared/deck.js`, `shared/phone-remote.js`
- Tests: `battery-alerts.js`, `disconnect-alerts.js`, `mediatray.js`, `phone-remote-pad.js`,
  `phonetype.js`, `trackpad-cue.js`, `locksync.js`, `keepawake.js`, `task-alerts.js`, `pcnow.js`, `deck.js`

## Not planned now

The native iOS app, Android TV, AirPlay receiving, the login-screen Full KVM edition, and
interface languages other than English. See
`../twindesk-reference.md`.
