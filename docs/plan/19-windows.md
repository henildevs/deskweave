# 19: Windows

Revision 1, before gate 0. Starts after the first release for Mac and Linux (18a). Written after seven runs on GitHub's Windows machines in a fork;
numbers in brackets such as (R4) name the run, see "Tried". What was not tried says so.

## Goal

A Windows computer is a full member of the desk: found, paired, clipboard, files, mouse and keyboard both ways, with the same window. It stays as light
as on Linux, and it never asks for more rights than an ordinary program has.

- **For:** Windows 11 on Intel and AMD (`x86_64-pc-windows-msvc`). Windows 10 22H2 should work, but GitHub has no such machine. ARM is under "Later".
- **Our own code** (#59, #60): nothing is ported and no GPL dependency is added. TwinDesk only shows which problems exist. Its `windows/test` and
  `windows-helper/test` are n/a, except as a list of cases for gate 0.

## What people see

| | |
|---|---|
| Install | one file, `deskweave-windows-x86_64.exe`, double click. No administrator, no questions. It goes to `%LOCALAPPDATA%\Programs\Weave` |
| Start | "Weave" in the start menu. "When you log in" in the settings starts it with the computer |
| While it runs | an icon beside the clock, with the menu of Linux: who is connected, pause, open the window, quit |
| Update | install the new file over the old one. The installer first ends the daemon in the orderly way |
| Remove | Settings, Apps. Settings, keys and paired devices stay, as on the other systems; the page names the folder |

### The first start, honestly

| What Windows shows | When | What to do |
|---|---|---|
| The browser may say that the file is not often downloaded | download | keep it, after checking where it comes from |
| **"Windows protected your PC"** | first start of the unsigned installer, and again with **every** new version | "More info", "Run anyway". An organisation can forbid that |
| **Smart App Control blocks it, without "Run anyway"** | Windows 11 computers on which it is on | nothing. Weave does not run there until it is signed. We say so, and never advise turning it off |
| **The question of the firewall** | the first start of the daemon | allow *private* networks. This needs an administrator's yes |

- **Without the yes to the firewall,** Windows makes rules that block Weave, also if a user without administrator rights presses "Allow". Then nobody
  finds this computer, and files sent from here are not fetched. The window says under "No device found": "Windows may block Weave. Ask for it to be
  allowed on private networks in Windows Security, Firewall." We set no rule ourselves, as on Linux and Mac. The question does not come on
  GitHub's machines (R2), so its wording is checked by hand.
- **What signing costs.** Nothing is bought. A paid certificate would not even remove the first warning: Microsoft says that a new signed file is
  warned about, too, until enough people have used it. But a signature is what Smart App Control wants, and it carries the good name to the next version.

| Way | Price | For us |
|---|---|---|
| Unsigned | nothing | **the first Windows release** |
| [SignPath Foundation](https://signpath.org/terms) | free for open source | **next:** apply after that release, because a project must already be released, and be known a little. Their name stands as the publisher. Needs a page "Code signing policy" and a person's yes for each release. GPL is fine. They may say no |
| Microsoft Store, as MSIX | free for one person in most markets; Microsoft signs, no warning at all, updates included | the owner decides: an account with an identity card and a photo of the face. Another kind of package, see "Later" |
| Microsoft Artifact Signing | from 9.99 dollars a month | a single person must live in the USA or Canada |

### What does not work, and what we say

| What | What we do |
|---|---|
| **A program that runs as administrator is in front** (Task Manager, an installer) | Windows keeps an ordinary program away from it. `SendInput` even reports success while nothing happens, and the hook sees no key and no mouse (R4). So Weave looks at the program in front, which it may (R4). Driving: the pointer does not cross, or comes home. Driven: control goes back. The window: "A program with administrator rights is in front. Windows does not let Weave work there." |
| **"Do you want to allow this app …" and the lock screen** | They are on a desktop that only Windows itself may use. The pointer comes home, and all keys are let go. "This computer is locked or asks for permission. Answer there, with its own mouse." |
| Ctrl+Alt+Del, Win+L | always act on the computer with the keyboard. Win+L locks it, so the pointer comes home |
| Remote desktop into this computer | clipboard and files work. Mouse and keyboard say "not while somebody uses this computer from far away" |

**Decided: nothing here gets around that.** No administrator rights, no service that runs as the system, no driver, no `uiAccess` (Microsoft keeps
that for assistive programs), no advice to turn a protection off.

## The parts

Each is one PR, tried by CI, and from 19c on each leaves the programs as a file to try. New files are named `windows*.rs`, so that CI knows them.
Lines are guesses, with tests. Bytes are what the daemon grows, also guesses where no run is named.

| Part | Done when | Files | Windows calls | Lines | Bytes |
|---|---|---|---|---|---|
| **19a** The core runs | daemon and command find, pair and ping a Linux computer | `deskweave-core/{paths,pipe}.rs`, `control/mod.rs`, `daemon.rs`, `fsutil.rs`, `policy.rs`, `netwatch.rs`, `netif.rs`, `identity.rs`, `discovery.rs`, `mdns.rs`, both programs in `bin/` | named pipe, security descriptor, `RegGetValueW`, `NotifyUnicastIpAddressChange` | 600 | 2.03 MB in all (R6) |
| **19b** CI and budgets | the shared tests pass there, sizes and memory have limits | `tests/common/`, `scripts/budget.ps1`, `ci.yml`, `ci_plan.py`, `architecture.md` | none | 450 | 0 |
| **19c** The window | it opens, pairs and changes settings | `deskweave-ui/src/{daemon,chooser,drag,main,words}.rs`, `build.rs`, a manifest | pipe as in 19a, `IFileOpenDialog`, `SHOpenFolderAndSelectItems` | 450 | window 5.7 MB (R6) |
| **19d** Icon, pop-ups, login | closing the window leaves an icon; it starts at login; logging out ends it cleanly | `windows_thread.rs`, `windows_icon.rs`, `login.rs`, `icon.rs` (its `View` is shared), `features.rs` | `Shell_NotifyIconW`, a hidden window, `RegSetValueExW`, `WM_ENDSESSION` | 550 | 40 KB |
| **19e** Clipboard | text and pictures both ways, secrets left out | `clipboard/{mod,windows}.rs` | `AddClipboardFormatListener`, `OpenClipboard` and its family | 550 | 150 KB |
| **19f** Files | send and receive files and folders | `files/{dir_windows,disk,name}.rs` | `CreateFileW`, `GetFileInformationByHandleEx`, `GetDiskFreeSpaceExW` | 600 | 300 KB |
| **19g** Being driven | a Linux computer moves, clicks and types here | `kvm/{mod,windows,windows_keys}.rs` | `SendInput`, `EnumDisplayMonitors`, raw input, `GetTokenInformation`, `SetWinEventHook` | 550 | 40 KB |
| **19h1** Driving, the rules | the pure part decides for each event; tested on Linux, too | `kvm/windows_core.rs` | none | 500 | 20 KB |
| **19h2** Driving others | the pointer leaves over the edge and always comes home | `kvm/{capture,windows_capture}.rs` | raw input, `SetWindowsHookExW`, a tiny window | 550 | 30 KB |
| **19i** Installer and release | a double click installs, updates and removes it | `packaging/windows.nsi`, `scripts/try-windows.ps1`, `release.yml`, `release.py`, `install.md` | none | 400 | 0 |
| **19j** Dragging files over the edge | later, after the first Windows release; begins with a try, like 07c | `kvm/windows_drag.rs` | `RegisterDragDrop` | 450 | 20 KB |

**Order.** 19a, 19b, then 19c, so that everything after it can be tried without a terminal. 19f can be written beside 19d; 19e needs the hidden window of
19d. 19g to 19h2 one after the other. The first Windows release follows 19i. If 19f grows over the limit, folders become a PR of their own.

**Crates.** `windows-sys` 0.61.2, already in the tree through tokio and `socket2`: only declarations, so it costs nothing by itself. The window has the
crate `windows` 0.62.2 through Slint, and uses that for the file dialog. New in the daemon, only on Windows: `png` 0.18.1, which the tests of the window use
already (19e). New for building only, 19c: `embed-resource`, for icon, version and manifest; its version is pinned there. `if-addrs`, `ring`, `rustls`, `rcgen`,
`socket2` build as they are.

**How far away are we?** `deskweave-core` builds today. The daemon stops at 25 errors in five files, with `files` at 42 in seven, the window at 12 (R2). They
come in layers, so there are more behind them. With about 40 changed lines, a throwaway build of the core started, answered on a pipe and ended (R5).

## The hard points

### 1. Control socket: a named pipe

`\\.\pipe\deskweave-<SID of the user>`. With `DESKWEAVE_RUNTIME_DIR` set (tests), a name made from that folder.

- **Why no Unix socket?** Windows has them, but tokio does not offer them there, and Rust's own are not stable. tokio has named pipes, with what we need.
- **Rights:** `O:<user>D:P(A;;GA;;;<user>)` and "no remote clients". Another user is refused (R2). The default is not enough: with it, another user **can
  open our pipe for reading** (R2). An administrator can take over anything, like root on Linux.
- **Both sides check.** Somebody else could own the name first. The daemon makes the *first* instance, or stops. The command and the window look at the owner of
  the pipe before the first word, and connect so that the other side may not act in their name (`SECURITY_IDENTIFICATION`).
- **The command and the window** use blocking reads with a time limit. A plain `File` on a pipe has none, so `pipe.rs` wraps an overlapped read and write,
  about 120 lines, for both.

### 2. One daemon for each user

The first instance of the pipe is the lock: a second daemon gets "access denied" (R1) and ends with code 3, as today. Nothing stale is left after a crash.
A second person who is logged in has a daemon of their own; port 1716 is taken then, and the next free one is used, as today.

### 3. Private files, settings, policy

- **One folder:** `%LOCALAPPDATA%\deskweave`, for keys and settings. Not the "roaming" one, which organisations copy to a server.
- **Rights:** what is made there belongs to the user, the system and the administrators (R2). That fits `0700`. `ensure_private_dir` also sets exactly these three, so
  that a folder chosen by a variable is private, too. Encrypting with the password of the user is not needed: programs of the same user could read it anyway.
- **Replacing a file** by a rename works, also while it is open (R2). A folder cannot be flushed there (R2), so that step is left out.
- **Policy:** the registry, `HKLM\SOFTWARE\Policies\Deskweave`, list `Off`. Only administrators can write there, and it is the place their tools know. No check of
  owners and rights is needed, as a file would. Something of a wrong kind in it turns everything off, as today.
- **Ports:** on Windows `SO_REUSEADDR` lets another program take a port over. So the TCP port gets `SO_EXCLUSIVEADDRUSE`. Only the two UDP sockets for
  discovery stay shared; what comes in there is not trusted anyway.

### 4. Threads

tokio sleeps in one call of Windows, and a message loop in another. They cannot share a thread without polling. So, two named exceptions in `architecture.md`:

| Thread | Lives while | Does |
|---|---|---|
| `windows` | clipboard, icon, or mouse and keyboard are in use | a hidden window: news of the clipboard, icon and its menu, lock, sleep, end of the session, change of screens. It only wakes the daemon |
| `input` | a neighbour is open or this computer is driven | raw input and the hooks. Nothing else, because all input of the computer waits for it |

They are two, because the shell can be slow to answer about the icon, and the mouse would stand still meanwhile. Both sleep. A thread with both hooks
costs about 30 KB (R1). Without these features the daemon has **one** thread (R5). A few threads of Windows itself come at the start and go after a while.
The hidden window is a real one, because a "message-only" window gets no broadcasts.

### 5. Being driven (19g)

- **Keys** go in by place, as scan codes, so the layout of this computer decides, as everywhere. The codes come from [Microsoft's table](https://learn.microsoft.com/en-us/windows/win32/inputdev/about-keyboard-input). Each repeat of the sender is sent.
- **Motion:** Windows applies its own acceleration to injected steps: 10 became 8, and 50 became 88 (R1). The sender has done that already. So we add up the
  place ourselves and send it as an absolute position on the whole desktop. CI checks that each pixel is hit.
- **Our mark** is a number in `dwExtraInfo`. The hook sees it (R1). What does not carry it is the hand of somebody here, and takes control back. "No device" is no
  sign for that: a touchpad may have none either, says Microsoft.
- **Who notices local use?** Raw input, only while driven. It reports and holds nothing up.
- **The program in front** is looked at when it changes (`EVENT_SYSTEM_FOREGROUND`), not by a timer. If it has more rights than we do, `return` is sent, with a new
  optional word `why`, so that the other window can say it. Older versions ignore it.

### 6. Driving others (19h), and never losing the mouse

**At home** there is no hook. Raw input tells of motion, and only motion; it works in the background (R3). At the edge the pointer stands still, and the step
still says how hard somebody pushes (R3). So a hanging Weave cannot slow the mouse down at home, and no key is seen.

**While driving:** both hooks keep all input. The pointer goes to the middle of its screen, as on a Mac. A step is "where it would be" minus "where it is" (R1), so it feels
like this mouse. Windows has no call to hide the pointer everywhere, and changing the pointers of the system would outlive a crash. Instead a window of 3 by 3
pixels, nearly transparent, stands under it and shows no pointer: it is gone, the program in front stays in front (R4), and if we die the window dies, too.

| What goes wrong | What happens | Seen |
|---|---|---|
| The daemon is killed | mouse and keyboard are free after 1 to 3 ms | R1, both systems |
| The daemon hangs, its input thread lives | that thread takes everything back after 1.5 s: it owns hooks and window | same rule as on the Mac; test in 19h2 |
| The input thread hangs | Windows waits 300 ms for each event and then passes it on: slow, but free. Microsoft allows up to 1 s | R1, both systems |
| Windows throws the hook out without telling | raw input also hears what a hook keeps (R3). Motion there that the hook did not see: come home | R3; Microsoft warns of it, we did not see it in 28 late answers |
| A program with more rights comes to the front | the hook is blind, so typing would go to the wrong place. Look before crossing, and at each change: come home | R4 |
| Lock, "Do you want to allow", sleep, other user | `EVENT_SYSTEM_DESKTOPSWITCH` and the news of the session: come home, let go of all keys | by hand |

- The callback only takes one lock, decides in `windows_core.rs` and wakes the daemon. No log, no disk, no call into the shell.
- On layouts with AltGr, Windows adds a left Ctrl that nobody pressed. It must not reach the other computer. Known from others, a test in 19h2.
- A mouse that reports places instead of steps (tablets, virtual machines, remote desktop) does not cross, as on X11.
- Fast mice send up to 8000 steps in a second. Raw input is then read in bundles. What that costs is measured in 19h2.

### 7. Several screens with different scale

All three programs say in their manifest that they know each screen's scale. Then every number is a real pixel, in all calls. The outer edges come from
`EnumDisplayMonitors`, and the walk over screens with gaps is the one we have. GitHub's machines have one screen, so this is tested with made-up lists and by hand.

### 8. Clipboard

- **No polling.** Windows tells of each change. But one copy from PowerShell gave **three** messages (R1): the number of the clipboard is compared and the content read once.
- **Reading can wait for the program that copied,** and that one may hang. So it runs in the blocking pool, one at a time. If another program holds the clipboard open: five
  tries in 100 ms. This becomes part of the exceptions for the blocking pool.
- **Text:** `\r\n` there, `\n` on the wire, and the comparison against echoes uses the second form.
- **Pictures:** the format `PNG` if it is there, else the bitmap that Windows always offers, made into PNG with the crate `png`. When we write: `PNG`, and a bitmap only when
  a program asks for it. Written in safe Rust, because the picture comes from another device. The limits for size and pixels stay.
- **Secrets:** with `ExcludeClipboardContentFromMonitorProcessing`, or a zero in `CanIncludeInClipboardHistory` or `CanUploadToCloudClipboard`, nothing is sent, as on the other
  systems. The marks can be read (R1). Also the older `Clipboard Viewer Ignore`, which some password managers set.
- **What we write is marked "not to the cloud",** so that Windows does not send text of another device to Microsoft. The history on this computer stays the user's choice.

### 9. Files

- **Names.** `clean_name` already replaces what Windows forbids. New, on Windows: `CON`, `PRN`, `AUX`, `NUL`, `COM1` to `9`, `LPT1` to `9`, also with an ending, get a `_` in front. This is
  no detail: writing a file `NUL` **reports success and keeps nothing** (R2).
- **Long paths** work without any setting: 537 characters (R2), because Rust writes them in the long form.
- **Mark of the web.** Every received file gets `Zone.Identifier` with zone 3, as it gets the quarantine mark on a Mac. It survives the rename at the end (R2). Office then opens it
  protected, and programs are checked. Disks without such marks (FAT) go without, with a line in the log.
- **No way out of the folder.** Unix opens everything through the open folder. Windows has no simple call for that. Instead each folder on the way is opened, never through a link, and
  held so that nobody can rename or replace it until the work is done. A test tries exactly that swap.
- Sending: the button and dropping on the window. An entry in Explorer's menu is under "Later".

### 10. The window, icon and pop-ups

- **Slint draws the same window** with the software renderer: tried on GitHub's machine, looks as on Linux (R6). All three programs share the design; only words change ("beside the clock").
- Daemon and window are marked as window programs, else a black console opens beside them (seen in R2). The command stays a console program. Without a console the daemon writes its
  log to `%LOCALAPPDATA%\deskweave\deskweaved.log`, new at each start.
- **Pop-ups** through the icon (`NIF_INFO`): Windows accepted one in 19 ms (R6), without another library. At most 63 and 255 characters, and no buttons. Pop-ups with buttons need an
  entry in the start menu with an ID and a large library: "Later". With the icon off there are none.

### 11. Sleep, end, login

- Before sleep: come home, let go of all keys. After it: announce again, as after a change of the network.
- End of the session and the installer: the hidden window hears it and the daemon ends as with `stop`, in at most 2 s. While no feature runs there is no window, and nothing to clean up.
- **Login:** one value in `HKCU\…\CurrentVersion\Run`. It stands in Settings, Apps, Startup. If somebody turns it off there, we cannot read that in a documented way, so the text says "Windows can
  still have it turned off".

## Features and budgets

| Feature | On Windows |
|---|---|
| `mdns`, `clipboard` (with images), `files`, `kvm`, `icon` | yes |
| `notifications` (of a phone) | list in the window, pop-ups without buttons |
| `drag` | receiving from a Mac: with 19f and 19g. From Windows: 19j |
| `kvm-portal` | does nothing, as on a Mac |

A build without a feature has none of its code, calls or crates. The switches, the choice for each device and the policy work as they are.

**Measured, release build:** the size of the program, the memory that belongs to it alone ("private") after 10 s, and processor time in 30 s.

| | Measured | First limit |
|---|---|---|
| Daemon without features | 2.03 MB (R6) | 2.4 MB |
| with `mdns` | 2.15 MB; ready in 28 to 59 ms; private 1.2 MB, 7.3 MB with shared pages; 1 thread; 0 ms (R5) | private 2 MB, 10 MB with shared pages, 20 ms |
| with all but `files`, without the Windows sides | 2.40 MB (R6) | |
| Everything | about 3.0 MB, a guess | 3.5 MB |
| Command | 0.30 MB, without `files` (R6) | 0.6 MB |
| Window, with made-up devices | 5.69 MB; private 6.2 MB, 24 MB with shared pages; 0 ms at rest (R6) | 6.3 MB; private 9 MB, 30 MB |
| Window, from the start until it stands there | 27 to 73 ms, six starts, until Windows knows the window (R7) | 500 ms |
| Installer | 2.98 MB, still without `files` (R7) | 4 MB |

For comparison: an empty program with tokio, rustls and both hooks has 1.03 MB and 1.3 MB private memory (R1).

**Installer: NSIS**, free under the zlib licence. The same three programs, both without an administrator:

| | NSIS 3.13 (R7) | Inno Setup (R6) |
|---|---|---|
| Download | 2.98 MB | 4.91 MB |
| Its own uninstaller on the disk | 38 KB | 4.45 MB, more than our daemon |
| Installs in | 0.7 s | 3.1 s |

Both removed everything they had installed. NSIS is not on GitHub's machine, so CI gets one fixed version and compares its SHA-256.

## Tests

**What GitHub's machines can do** (`windows-2025`, and `windows-11-arm`): there is a real desktop, 1024 by 768, one screen, with mouse, shell and clipboard. Hooks see `SendInput`, raw
input too, the pointer moves, windows can be photographed (R1, R3, R6). There is no Windows 11 machine with an Intel processor. The user there is an administrator **without** the question for
permission, so everything runs with high rights; a program with a lower label shows the difference (R4).

| In CI | By hand, on a real computer |
|---|---|
| names, keys, core of the capture (also on Linux) | the warnings at the first start, the firewall, Smart App Control |
| pipe: another user, a second daemon, a stolen name | real mouse, touchpad, fast mouse; does it feel right |
| clipboard: text, picture, marks of secrets, a program that hangs | screens with different scale, plugged in and out |
| files: forbidden names, swap of a folder, mark of the web, full disk | lock, "Do you want to allow", sleep, change of user, remote desktop |
| driven: each pixel, keys, wheel, a hand here takes over | pop-ups: GitHub's machine has "do not disturb" on, none was seen (R6) |
| driving: cross, 150 times home, killed, hanging daemon, hanging thread, hook gone, administrator in front | AltGr and other layouts, a password manager, Office and Paint for pictures |
| installer: install, update while it runs, remove | Windows 10 |

By hand only from 19c on, with a double click, and with a list of few steps for each part.

| Job | Runs for | Minutes |
|---|---|---|
| `windows`: clippy, build, limits, installer from 19i on | everything that can change the daemon | about 6 without stored builds, 2 to 3 with (2 for the daemon, R5) |
| `windows-tests` | the same, and tests | about 5, at the same time as `windows` |
| `windows-window` | the window, 19c on | 8 without stored builds (R6), about 3 with |

- `ci_plan.py`: a file `windows*.rs` or `*.nsi` starts only these jobs. A file for X11, Wayland or the Mac does not start them. `features` checks two builds for Windows, none and all.
- Pull requests use `windows-2025`. `windows-11-arm` runs the tests after a merge, as Apple silicon does. Windows machines did not make us wait in any of the seven runs, unlike Macs.
- `release.yml` gets the jobs `windows` and `windows-try`. The draft has one file more, with its sum and its statement of origin.

## Risks, and what we do not know

| | |
|---|---|
| **Virus scanners** may dislike a new, unsigned program that has a keyboard hook and starts at login | hooks only while driving helps. If one reports it: tell the maker, and say it on the page. Signing helps most |
| **SignPath may say no** | then it stays unsigned, or the Store |
| Games and full screen | some read the mouse in their own way or hold it. Scroll Lock keeps the pointer here. Injected places instead of steps may not turn the view in a game |
| Is the mouse blocked only when an administrator's program is in front, or also when it lies under the pointer? | tried only with both. A try at the start of 19g |
| How Windows names network adapters (`vEthernet`, virtual ones) | `netif.rs` knows Linux names; 19a adds those it finds |
| Port 5353 beside Windows' own mDNS | opening it worked (R5); whether both hear every answer is tested in 19a |
| Dragging from Windows | the plan: our own window at the edge is asked by Windows what is dragged, only then. Whether the drag then ends without dropping has to be tried |
| The real mouse skips what was tried here | all tries used injected input, as on the Mac |
| The window can open partly outside a small screen (R6) | 19c places it inside |

## Later

Signing with SignPath; the Store (needs an MSIX, which also gives updates); pop-ups with buttons; "Send with Weave" in Explorer; dragging (19j); ARM (the small tries of R1 ran there unchanged); touchpad
gestures; saying for sure that the firewall blocks us; `winget`; automatic updates (20).

## Tried

All on 2026-12-23, branch `try/windows` of a fork. System: Windows Server 2025, build 26100. R1 also on Windows 11, build 26200, ARM, with the same answers.

| | Run | What |
|---|---|---|
| R1 | 51435471439 | desktop, hooks, late and killed hooks, clipboard, smallest program. Its last step, another user at the pipe, failed by a mistake in the try |
| R2 | 51436133208 | our crates, feature by feature; pipe and another user; names, marks, long paths; the window with made-up devices |
| R3 | 51436662702 | raw input, the edge of the screen. Hiding the pointer and the administrator failed by mistakes in the try |
| R4 | 51437243904 | both again: the pointer is hidden, and a program with ordinary rights in front of one with high rights |
| R5 | 51437378648 | the core of the daemon runs, three starts. Red at the end only because the try used a command that does not exist |
| R6 | 51438579518 | sizes, icon, window without a console, installer made with Inno Setup. Its times for the window are wrong, see R7 |
| R7 | 51440969389 | start of the window, installer made with NSIS |

**Only read, not tried:** all that Windows shows at the first start, signing, the lock screen and the desktop of "Do you want to allow", remote desktop, sleep.

## Sources

- Input: [keyboard hook](https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelkeyboardproc), [mouse hook, time limit](https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelmouseproc), [`SendInput`](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendinput), [raw input](https://learn.microsoft.com/en-us/windows/win32/inputdev/about-raw-input), [its header](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-rawinputheader), [events](https://learn.microsoft.com/en-us/windows/win32/winauto/event-constants)
- Rights: [the question for permission](https://learn.microsoft.com/en-us/windows/security/application-security/application-control/user-account-control/how-it-works), [`uiAccess`](https://learn.microsoft.com/en-us/windows/win32/winauto/uiauto-securityoverview), [pipes](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights), [shared ports](https://learn.microsoft.com/en-us/windows/win32/winsock/using-so-reuseaddr-and-so-exclusiveaddruse), [session news](https://learn.microsoft.com/en-us/windows/win32/termserv/wm-wtssession-change)
- First start: [SmartScreen](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation), [Smart App Control](https://support.microsoft.com/en-us/windows/security/threat-malware-protection/smart-app-control-frequently-asked-questions), [firewall](https://learn.microsoft.com/en-us/windows/security/operating-system-security/network-security/windows-firewall/rules), [ways to publish](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/choose-distribution-path), [Artifact Signing](https://learn.microsoft.com/en-us/azure/artifact-signing/quickstart), [free Store account](https://blogs.windows.com/windowsdeveloper/2025/09/10/free-developer-registration-for-individual-developers-on-microsoft-store/)
- Clipboard and files: [formats and marks](https://learn.microsoft.com/en-us/windows/win32/dataxchg/clipboard-formats), [owner](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setclipboarddata), [names](https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file), [long paths](https://learn.microsoft.com/en-us/windows/win32/fileio/maximum-file-path-limitation)
- Rest: [icon and pop-ups](https://learn.microsoft.com/en-us/windows/win32/api/shellapi/ns-shellapi-notifyicondataw), [start at login](https://learn.microsoft.com/en-us/windows/win32/setupapi/run-and-runonce-registry-keys), [network changes](https://learn.microsoft.com/en-us/windows/win32/api/netioapi/nf-netioapi-notifyunicastipaddresschange), [Unix sockets in Rust](https://github.com/rust-lang/rust/pull/147335), [GitHub's machines](https://docs.github.com/en/actions/reference/runners/github-hosted-runners)
