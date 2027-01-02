# 18a: The first release, for Linux and Mac

Revision 2, after gate 0. Needs 06 (window, starting at login). Windows came with 0.2.0: what a release has for it stands in plan 19, part 19i.

## Goal

Somebody finds **Weave** on GitHub, downloads one file, installs it with a double click and starts it like every other program. Two computers are
connected without a terminal. Every file of a release is built by GitHub from a commit on `main`, and anybody can check that.

**Decided by the owner:** the name is "Weave". There will be no paid Apple account, so Apple does not check the app and macOS warns about it. Only
GitHub, no Homebrew. One download for both kinds of Mac. No automatic updates (20). GPL-3.0-only for now. What is published stays under it for
everybody who has it (#59).

**Our own code** (issue #59): nothing is ported. TwinDesk's `packaging.js`, `firewall-utf8.js` and `linux-firewalld-zones.js` are n/a: we have no such
lists and read no firewall.

## What people see

Four downloads. Their names are the same in every release, so a link to the newest one never changes. What people see on Windows stands in plan 19.

| File | For | Size |
|---|---|---|
| `deskweave-linux-x86_64.deb` | Ubuntu 22.04 and newer, Debian 12 and newer, and what builds on them | 4.4 MB (measured) |
| `deskweave-linux-x86_64.rpm` | Fedora; the same file works on openSUSE Leap 16 and Tumbleweed | 4.4 MB (measured) |
| `deskweave-mac-universal.dmg` | macOS 13 and newer, Intel and Apple silicon in one file | 6.9 MB (measured) |
| `deskweave-windows-x86_64.exe` | Windows 11 | 3.4 MB (measured) |

| | Linux | Mac |
|---|---|---|
| Install | double click, "Install", password | double click, drag Weave to Applications |
| First start | "Weave" in the list of programs | the same, then see below |
| Update | close the window, install the new file over the old one | "Quit Weave", drag the new one to Applications, "Replace" |
| Remove | in the program that lists what is installed | "Quit Weave", move it to the Trash |

- Opening the window starts Weave, as today. "When you log in" in its settings starts it with the computer. Nothing tells of a new version (20); the
  page says how to follow the releases.
- **Where a double click does not do it,** the page names the command: `sudo apt install ./<file>`, `sudo dnf install ./<file>`, `sudo zypper install ./<file>`,
  and for removing `sudo apt`, `dnf` or `zypper remove deskweave`. Which system needs it is found out by hand, see "Tests": reports say that the App Center of Ubuntu 24.04 neither replaces nor removes
  such a package, and that 22.04 may open it as an archive.
- **After an update on Linux the old daemon goes on running,** so no transfer breaks off. The new window says "Another version of Weave still runs",
  with the button "Start again". That exists already. If the old window is still open, the new one only brings that one to the front, so it has to be
  closed first. It says so itself: "Weave was updated. Close it and open it again." It looks whether its file is another one when it hears
  from the daemon or gets the focus.
- **What stays after removing:** settings, keys and paired devices; a package must not touch anybody's home folder. The page names the folders. It
  also says: first turn off "When you log in" and forget the devices, which takes the entries out of the file manager's menu.

### The first start on a Mac

A downloaded app that Apple has not checked is stopped once. These are the steps that Apple itself describes:

| macOS | What happens | What to do |
|---|---|---|
| 13, 14 | A message that Apple cannot check the app | In Finder, Control-click the app, "Open", then "Open" again |
| 15, 26 (27 the same, as far as Apple's page says) | A message that Apple could not verify it, with "Done" and "Move to Trash" | "Done". Then System Settings, Privacy & Security, scroll down to Security, "Open Anyway". The button is there for about an hour. Then two more questions: confirm, and the password |

After that it opens like every other app, **until the next update: then the same steps again.** On 15 and newer macOS also asks whether Weave may find
devices in the local network. Without "Allow" it finds nobody. After an update it may ask that again: Apple says it cannot follow an app without a
certificate reliably.

- Apple writes on the same page that opening unchecked apps is the most common way for a Mac to get infected. We say that, too, link the page, and
  explain how to check where the file comes from. Nobody should do this out of habit.
- **On a Mac that an organisation manages, this can be forbidden.** Then the organisation decides, and we offer no way around it. We never remove the
  mark of a download, and never advise turning a protection off.

People who work with a terminal anyway can build it on their Mac with `scripts/mac-app.sh`. There is no warning then, because what a Mac compiles
itself has no mark of a download. The page says so under "Build it yourself", after the disk image.

### The permission *Accessibility* after an update

It is needed only on a Mac that shares its mouse and keyboard or is controlled. macOS remembers an app by a sentence in its signature, the "designated
requirement". Without a certificate ("ad hoc") that sentence fits only this one version, says Apple. So **up to 0.1.0 the permission does not survive an update,**
even if the switch may still look on. The page says: take Weave out of the list, then turn the feature on again.

**Since 0.1.1 a release is signed with a free certificate of our own (18a5, issue 107).** Then that sentence says: this ID, and this certificate.
Tried on GitHub's Mac: what macOS notes for one version fits the next one, and an app that somebody else signs is refused. Everybody with 0.1.0 has
to allow Weave once more, so it came as early as possible. What it does not change: the warning at the first start.

The price is a secret key. Apple writes "Do not ship apps signed by self-signed certificates", and a stolen one cannot be revoked: then somebody
could build an app that macOS takes for Weave, on a Mac where Weave has the permission. So:

- The key lies in the environment `release` of the repository, which GitHub opens only for `main`. Only the job `mac` asks for it. That job compiles
  nothing and starts none of our programs; `mac-try` does that on other machines.
- The owner keeps a copy outside of GitHub. If the key is lost or stolen: make a new one, change its fingerprint in `scripts/try-mac-image.sh`, and
  tell people in `CHANGELOG.md` that they have to allow Weave once more.
- It is valid until 2046. Builds of pull requests and those made at home stay "ad hoc".

## The name

People see **Weave** everywhere: window, menus, pop-ups, `Weave.app`, the entry in the list of programs, texts of the packages, README, wiki, release
page. **The technical names stay `deskweave`:** command, daemon, crates, `.deb`, downloads, folders for settings and data,
variables, the `deskweave.*` packets. Why: `texlive-binaries` in Ubuntu and Debian contains `/usr/bin/weave` (looked up in the
package), and a package of ours with that file could not be installed beside it; Homebrew has another `weave`, too; and pairings and
settings depend on the technical names. After 0.3.1 the repository became `withweave/weave` and the ID of the app `io.github.withweave.weave`: that is
what permissions on a Mac depend on. So with the first version after 0.3.1 macOS has to allow Weave once more.

The name that people see stands in one place, `crates/deskweave-core/src/name.rs`, as a macro, so that `concat!` can build the sentences. The scripts
for the packages read it there. A test fails if "Deskweave" or "Weave" is typed elsewhere in the program. What must not change although it looks like
text: `# Made by Deskweave` in the entries of the file managers (we find our own by it), the folder `/Library/Application Support/Deskweave` of the
policy, the names of the fonts inside the program.

## How it is built and signed

**Who starts it.** Somebody with write access presses "Run workflow" on GitHub. Without "draft" it is a rehearsal, from any branch: everything is
built and tried, and nothing else happens. With it, and only on `main`, a **draft** is made at the end. Nobody else can see that, and **nothing is
published by itself:** a person presses "Publish release", after the owner's yes. That makes the tag, on the commit that was built. `.github/workflows/release.yml`:

| Job | What it does | May |
|---|---|---|
| `check` | `scripts/release.py`: stops, with a test for each case, unless the version has no tag yet and `CHANGELOG.md` has a section for it; for a draft also unless this is `main` and the full `ci.yml`, started by hand, has passed there for exactly this commit, on Apple silicon too | `contents: read`, `actions: read` |
| `linux` | builds without a cache, packs, and does the same once more with a higher version, for trying the update | `contents: read` |
| `linux-try` | tries the packages in seven systems, at the same time | `contents: read` |
| `mac-half` | builds without a cache, for each kind of Mac on an Intel Mac of its own, at the same time | `contents: read` |
| `mac` | makes the disk image from both halves, and signs it. Starts none of our programs | `contents: read` |
| `mac-try` | tries the same image on macOS 26 and 15 (Intel) and on Apple silicon | `contents: read` |
| `windows` | builds without a cache, makes the installer, and both once more with a higher version | `contents: read` |
| `windows-try` | tries the installer and the update | `contents: read` |
| `draft` | checks that the files are the ones that were tried, states their origin, makes a draft, adds all files and looks at them | `contents: write`, `id-token: write`, `attestations: write` |

- **What stops it:** any red job, or a file over its limit. A job that found no free Mac is started again alone.
- `ci.yml` is not run a second time: it ran on `main` already, and its Macs would wait again for one of the five there are. That full run is always started
  by hand; if it is missing, the message names the command.
- One release at a time: a concurrency group of its own, and a second run waits. All actions are pinned by their SHA, as in `ci.yml`.
- The files go from job to job as `release-linux`, `release-mac` and `release-windows`. Their SHA-256 sums go another way, as an output of the job that made them, and
  each later job compares them. The same sums stand in `SHA256SUMS` beside the files.
- **Started again after a failure,** `draft` deletes a draft of this version and makes a new one. A tag of this version stops it. If something fails, no
  draft is left. The rehearsal ends before it, so `scripts/release.py --self-test` runs its two scripts against a made-up GitHub, on each PR. The real one
  has made the draft of every release since 0.1.0.
- **The only secret is the key for the Mac app,** and only the job `mac` sees it. `draft` does not check out the repository, compiles nothing and runs no code of our dependencies: it only takes the
  finished files. So what is compiled never holds the right to write. A pull request can start none of this, and in a fork it does nothing.

**Three settings on GitHub, made once by the owner:**
- "Immutable releases" on. Then nobody can swap a file or move a tag of a release that is out.
- A ruleset for tags `v*`: only the owner makes, moves or deletes one. Else somebody with write access could put `v0.1.0` on another commit
  first, and publishing would take that tag.
- "Require approval of the most recent reviewable push" for `main`. Else the one who approves could push the last commit, too.

Just before "Publish release", the owner looks whether the draft names the commit of the green run, and checks its files with the command
below. A mistake is repaired by a new version. (An environment that waits for an "Approve" is not needed: publishing the draft is that approval.)

**What can be checked.** `actions/attest` states for each file: built by this workflow, from this commit. GitHub adds a statement for the whole
release and shows the SHA-256 of each file. This says where a file comes from, not that it is good. Somebody with write access could still make a
release by hand, and publish a draft without asking; and a workflow on a branch of theirs can make such a statement, too. So the command on the page asks for this workflow **and** for
`main`, where only the owner gets anything in without a review:
`gh attestation verify <file> --repo withweave/weave --signer-workflow withweave/weave/.github/workflows/release.yml --source-ref refs/heads/main`

**Up to 0.3.1** the files were built when the repository was still `henildevs/deskweave`. Their statements stayed with that account and name the old
workflow, and `--repo` finds them under neither name. Tried with all four files of 0.3.1, this works:
`gh attestation verify <file> --owner henildevs --signer-workflow henildevs/deskweave/.github/workflows/release.yml --source-ref refs/heads/main`

**Versions and changelog.** The one place is `version` in `Cargo.toml`. The first release is 0.1.0. A PR of its own raises it right before each
release, so until then a build of `main` has the number of the last one. It is not marked as "pre-release", because then the links to the newest file do not work; the text says that things
may still change. `CHANGELOG.md` is written by hand in the words of the window, a few lines for each version. Its section becomes the text of the
release, followed by the files, the steps for the Mac and the known limits.

**Signature on the Mac:** with the hardened runtime, in a release by our own certificate (see above), else "ad hoc"; Apple silicon starts nothing without one. **Nothing
nightly:** no nightly compiler, and no builds of `main` among the releases.

## Files, and where they go

| In both Linux packages | |
|---|---|
| `/usr/bin/deskweave`, `deskweaved`, `deskweave-ui` | in one folder, because each looks for the others beside itself |
| `/usr/share/applications/deskweave.desktop` | "Weave" in the list of programs. The file has the technical name of the window, or Wayland shows no icon |
| `/usr/share/icons/hicolor/512x512/apps/deskweave.png` | the icon |
| `/usr/share/metainfo/io.github.withweave.weave.metainfo.xml` | AppStream: name, text, licence, two pictures and the colours for programs that list software |
| `/usr/share/doc/deskweave/` | `copyright` with our licence, `licences.txt` for all libraries, `font-license.txt` |

- **The icon:** a W with five bands woven through it, on a rounded square (an icon of another shape is made smaller by macOS 26 and put on a grey
  one). Linux takes `packaging/icon.png`, 512 pixels. The Mac wants a wider margin: `packaging/icon-mac.png`, 1024 pixels with a square of 824 in the
  middle, and `sips` and `iconutil` of the Mac make its format from it. Windows takes `packaging/windows.ico`: its pictures must be PNG files with
  8 bits for each colour and for the transparency, without a palette. The view of another screen (11) has its icon for X11
  in `packaging/icon-48.bin`: the picture of 48 pixels out of `windows.ico`, as 128 colours of 4 bytes (red, green, blue, opacity) and then one byte for each dot,
  the number of its colour. A new icon is a change of these four files.
- **Licences.** Most libraries ask for their text to go along. `cargo-about` (pinned, only in the workflow) collects them, by
  `packaging/about.toml`. By itself it loses the names of the authors of seven libraries, because it does not recognise their
  file or chooses another. MIT asks for these names, so `about.toml` points to the files. Five libraries bring no file with their
  licence (four `lyon_*`, `taffy`), and four of Slint one with a blank for the name: there the authors stand beside the name
  of the library. `package-linux.sh` stops if a licence has a blank for the name and the library is not one of these nine. GitHub offers the source
  beside the files, as the GPL asks, and `Cargo.lock` names the exact version of each library.
- **Made with `dpkg-deb` and `rpmbuild`,** which GitHub's Ubuntu has already, from one folder and a short text for each. Other tools would have to be
  built and trusted. The packages have no signature of their own, as that needs a key. openSUSE may ask about it, and on
  Fedora 45 a plain `rpm -i` refuses such a package (tried), so the page says `sudo dnf install ./<file>`, which works.
- **Only packages that GitHub built are published.** Those made on somebody's computer contain the names of its folders.
- **The same lines in both,** before removing and not before an update, each with its own condition (`dpkg` says `remove`, `rpm` says 0): it ends the window, the daemon and the program for the picture of a screen, of all users. A program that can use the mouse
  must not go on after somebody removed it. It goes by `/proc/*/exe`, which must be `/usr/bin/deskweaved`, `/usr/bin/deskweave-ui` or `/usr/bin/deskweave-media`; after an update
  "(deleted)" stands behind it. By name it would end somebody's own copy, and a small Debian has no `pkill`. The root folder of the process must be ours,
  too: a program in a container on the same computer shows the same path. First it asks them to end, and after five seconds it ends them. Tried.
- **The `.deb` asks for** `libc6 (>= 2.35)`, `libgcc-s1`, `libfontconfig1`, `libx11-6`, `libx11-xcb1`, `libxcursor1`, `libxi6`, `libxkbcommon0`,
  `libxkbcommon-x11-0`, `libwayland-client0`. **The `.rpm`** asks for the same by the names of the files (`libX11.so.6()(64bit)`), which Fedora and
  openSUSE share. By hand, because the window loads most of them only while it runs, and no tool sees that. Recommended: `xdg-desktop-portal`, for
  choosing files.
- **No older system is needed for building.** What is built on Ubuntu 24.04 runs on 22.04: two functions of glibc 2.39 are used only where they exist.
  Tried. If a new compiler changes that, the test on 22.04 fails.
- **The pictures in a software centre** are those of the README, loaded from the tag of the release (`v@VERSION@`, filled in by `package-linux.sh`, which
  stops if a picture is not in the repository). Nobody can move such a tag, so a new picture on `main` changes nothing for a version that is out, and
  a release needs no step by hand. Until the release is published, the addresses of its packages lead nowhere.
- **Starting at login stays as it is,** one file in the home folder. A systemd service would be a second way for the same.

**In the disk image:** `Weave.app` and a link to Applications. Made by `scripts/mac-app.sh image`, from programs that are built already. In the
app: the three programs in `Contents/MacOS`, the icon in the menu bar in `Contents/Helpers` (18b), each for both kinds of processor, and in `Contents/Resources` the icon, `copyright.txt`,
`licences.txt` and `font-license.txt`.

- **Its libraries for Apple's systems** (`objc2` and its relatives, `block2`, `dispatch`, `objc-sys`) bring no file with their licence, and
  the names of some stand nowhere in them. So `licences.hbs` says who wrote them, as their repository does. `scripts/check-licences.sh` looks for
  names that are missing, for the packages and for the image.
- **Its look:** a picture with a ribbon that runs through the W to Applications, and no bars around it. `packaging/mac-image/` has the picture, and
  `DS_Store`, the file in which Finder keeps places and sizes. `mac-app.sh` copies both, and Apple's own `tiffutil` joins the picture for usual and
  for sharp screens. `layout.py` there says what is where; it wrote `DS_Store`, and it checks each image in `try-mac-image.sh`. A program that makes
  such images (`dmgbuild`) would have been the other way, but it would run with its libraries in the job that has the key for signing.
- **To change it:** the numbers in `layout.py`, then `layout.py write`. The ribbon meets the bands in the icon only at this place and size, so a new icon
  needs a new picture: `background.svg`, drawn at 640 x 400 by a browser, once and twice as sharp. It has to stay light below the icons: over a picture Finder writes the names in black, also on a dark Mac (seen on macOS 15
  and 26). Then look at it on a real screen, light and dark: no check sees whether it is beautiful.

## Changes in the program

- **"Quit Weave"** in the settings of the window, on both systems. A Mac had no icon in its menu bar then (18b), and GNOME often shows none, so nobody
  could end the daemon there without a terminal. It sends `shutdown`, the daemon lets go of all keys that are held and stops what it sends and
  receives, and the window closes when the daemon has ended. A transfer is not asked about, but the line says "No device can reach you then. Files on their way stop.", and while there are some "Files are still on their way. If you quit now, they stop.". What
  was forgotten just before is forgotten first. If the daemon hangs, the window stays and says so. For this line the window is 672 high at first, not
  640, and "Turn off for now" says it shorter.
- **Not from the disk image.** If the window lies on a disk in `/Volumes/` that cannot be written, or where macOS puts an app that was not moved (`AppTranslocation`), it starts no
  daemon and says "Move Weave to Applications, and open it there." If the installed one runs already, it shows that one. The check is in `paths.rs` of `deskweave-core`.
- **One line in the entry for the login** of a Mac, `AssociatedBundleIdentifiers`. Apple asks for it, so that macOS counts the daemon to the app for
  the permission of the local network.

## Firewall

Weave needs the ports of KDE Connect, and the usual programs have a ready rule for that. So we ship none and open nothing.

| Where | At first | What to do |
|---|---|---|
| Ubuntu | firewall off | nothing |
| Fedora Workstation | open from port 1025 up | nothing |
| `ufw` turned on | closed | in "Firewall Configuration" (`gufw`) add the ready rule "KDE Connect" |
| `firewalld`, other zones | mostly closed | in its program turn on the ready service `kdeconnect` |
| Mac with the firewall turned on | asks for `deskweaved` | "Allow". An organisation may forbid it |

The rules open 1714 to 1764, TCP and UDP. Weave uses 1716 UDP and 1716 to 1764 TCP. A package that opens ports without asking would decide something
that belongs to the owner of the computer. The window already names the firewall when something does not arrive.

## Sizes and limits

| | Now | Limit, checked in the workflow |
|---|---|---|
| `.deb`, `.rpm` | 4.4 MB each | 4.5 MB each, checked in `package-linux.sh` |
| `.dmg` for both kinds of Mac | 6.85 MB (8.37 MB in 0.3.1); for Intel only: 3.84 MB | 7.06 MB; for Intel only 3.96 MB; checked in `mac-app.sh`. It is made in two steps, because in one it was at times 1 MB larger with the same files |
| Installer for Windows | 3.4 MB | 3.5 MB, checked in `windows-installer.ps1` |
| On the disk | Linux 14.3 MB, Mac about 18 MB, Windows 8.7 MB | by the limits of `budget.sh` and `budget.ps1` for each program |

## Tests

| When | What |
|---|---|
| Each PR that builds the window | the packages are made in the job `app`; the `.deb` is tried in a container of Ubuntu 22.04, the oldest, the `.rpm` in Fedora, at the same time: about a minute and a half more. The job `mac-image` makes a disk image, for Intel only, and tries it whole with `scripts/try-mac-image.sh`: one to two and a half minutes |
| Only for a release | the packages in Ubuntu 22.04, 24.04, 26.04, Debian 12 and 13, Fedora and openSUSE Leap; the image on macOS 15 and 26 with Intel, and on Apple silicon. For Windows: 19i |

- **`scripts/try-package.sh <image> <packages> <the same, higher version>`, in each container:** install with the tool of the system; start `deskweave-ui` as an ordinary user under Xvfb: its
  window is there and `deskweaved` answers. Install a package with a higher version over it: the old daemon still answers. Remove: no program, no
  process and no file of the package is left, and the settings in the home folder are still there. The container needs `--cap-add SYS_PTRACE`, or the
  script cannot see the programs of others. It loses its network before anything of ours starts. Also there: a daemon of a second user that hangs,
  a copy in a home folder and a program of the same name in another container; the last two must go on.
  In a CI run the programs of the higher version are one byte longer, because the `rpm` of openSUSE leaves a file alone that is the same. Also `desktop-file-validate`, `appstreamcli validate`, and one version everywhere.
- **The update as people see it,** only for a release: the programs are built a second time with a higher version. The new window has the button
  "Start again"; after a press on it the daemon answers with the new version. (Changing the number in a finished program does not work: tried.)
  `try-package.sh` does it by itself when the higher version is another build.
- **`scripts/try-mac-image.sh <image> <processors>`, on each Mac:** open the image, copy the app; the signature is whole, with the hardened runtime;
  both kinds of processor are in each program; it starts, the daemon answers, and it ends. From the image itself it starts no daemon. No program
  may contain the path of a home folder other than GitHub's. The press on
  "Quit Weave" is tried on Linux, with a real window and a real daemon.
- **Not possible on GitHub:** the last step after the warning of macOS, which needs a password; macOS 13, 14 and 27, which GitHub does not offer. All
  before that was seen there, on 15.8 and 26.7, and stands in `docs/install.md`.
- **By hand, before the owner says yes:** install, update and remove with a double click on Ubuntu 22.04, 24.04 and 26.04, Debian and Fedora
  (there above all: does it take a package without a signature?), and write down where a command is needed; the image on a Mac, downloaded with a browser; connect two computers. On the Mac also: does it ask for the
  local network and *Accessibility* again after an update, and are the permissions the same if the window or the login started the daemon?

## Small PRs

| PR | Content | Lines, about |
|---|---|---|
| **18a1** | the name: texts, `name.rs`, `Weave.app` in `mac-app.sh`, tests, README, wiki. Nothing else | 200 |
| **18a2** | the Linux packages: `packaging/`, `scripts/package-linux.sh`, `scripts/try-package.sh`, icon, licences, `ci.yml`, `ci_plan.py` | 300 |
| **18a3** | the Mac: image for both kinds from `mac-app.sh`, icon, "Quit Weave", not from the image, the line for the login; `rustup target add aarch64-apple-darwin` only where the release is built (18a4), as every job would load 30 MB more for nothing; `mac-app.sh` in `ci_plan.py` belongs to `macos-intel` now, or its test is skipped | 230 |
| **18a4** | `release.yml`, `CHANGELOG.md`, `docs/install.md` (word for word what a Mac shows), `architecture.md` (Apple silicon is supported) | 280 |

18a2 and 18a3 can be written side by side; 18a2 is merged first, because both need the icon, `ci.yml` and `ci_plan.py`. Then a rehearsal, the tests by hand, and 0.1.0.

## Left out, and why

| | Why |
|---|---|
| Icon in the menu bar of a Mac | needs another main loop in the daemon, so a plan of its own: 18b, in Weave since 0.2.1 |
| A tarball | GNOME starts no program by a double click on its file, so it would need a terminal each time |
| Our own source for `apt` and `dnf` | would bring updates, but needs a key: with 20 |
| Homebrew | its own list takes no app that Apple has not checked, and a list of our own means typing commands |
| Flatpak, Snap, AppImage | a sandbox is in the way of mouse, clipboard and starting at login; an AppImage carries libraries along and is bigger |

## Tried, and only read

**Tried on 2026-12-23** with the programs that CI built from `main` and packages made by hand, in clean containers: Ubuntu 22.04 and 26.04, Debian 12
and 13, Fedora 45, openSUSE Leap 16 and Tumbleweed. In all of them it installed and the daemon answered. On Debian 13, Fedora and Leap also: the old
daemon and the old window survive an update, a second window does not open beside the old one, and removing ends both. The firewall rules were read in
the packages `ufw`, `gufw` and `firewalld`.

**Only read:** what a Mac shows on 13 and 14, and after the password; that a certificate of our own keeps *Accessibility* in the settings of a real Mac; what a double click on a package does on each system. **Not
looked at:** whether "Weave" is somebody's trademark.

**Sources**
- Opening an app, by Apple: [macOS 13](https://support.apple.com/guide/mac-help/mh40616/13.0/mac/13.0), [15](https://support.apple.com/guide/mac-help/mh40616/15.0/mac/15.0), [26](https://support.apple.com/guide/mac-help/mh40616/26/mac/26), [the messages](https://support.apple.com/en-us/102445), [the change with 15](https://developer.apple.com/news/?id=saqachfa), [managed Macs](https://support.apple.com/guide/deployment/dep61dc030/web). By others: [the questions, and building it yourself](https://eclecticlight.co/2024/10/01/living-without-notarization/)
- Signature: [TN3127](https://developer.apple.com/documentation/technotes/tn3127-inside-code-signing-requirements), [TN2206](https://developer.apple.com/library/archive/technotes/tn2206/_index.html), ["Do not ship"](https://developer.apple.com/library/archive/documentation/Security/Conceptual/CodeSigningGuide/Procedures/Procedures.html), [a project that does it](https://github.com/jackielii/skhd.zig/blob/main/docs/CODE_SIGNING.md), [local network, TN3179](https://developer.apple.com/documentation/technotes/tn3179-understanding-local-network-privacy), [icons on macOS 26](https://9to5mac.com/2025/08/08/macos-tahoe-fix-gray-box-icons/)
- GitHub: [immutable releases](https://docs.github.com/en/code-security/concepts/supply-chain-security/immutable-releases), [environments](https://docs.github.com/en/actions/reference/workflows-and-actions/deployments-and-environments), [`actions/attest`](https://github.com/actions/attest)
- Homebrew: [what it accepts](https://docs.brew.sh/Acceptable-Casks), [its `weave`](https://formulae.brew.sh/formula/weave)
- Linux: [App Center and `.deb`](https://www.omgubuntu.co.uk/2024/07/app-center-update-adds-deb-install-support), [GNOME and programs](https://gitlab.gnome.org/GNOME/nautilus/issues/437)
