# 19: Windows

Revision 3, 24 December 2026. **In `main`:** 19a to 19i. **Open:** 19j. The first release with Windows is 0.2.0.
Written after eleven runs on GitHub's Windows machines in a fork; numbers in brackets such as (R4) name the run, see "Tried". What was not tried says so. Revision 3 adds what
other programs of this kind learned the hard way, from their documentation and from reports of their users. No code of them is used (#60).

## Goal

A Windows computer is a full member of the desk: found, paired, clipboard, files, mouse and keyboard both ways, with the same window. It stays as light
as on Linux, and it never asks for more rights than an ordinary program has.

- **For:** Windows 11 on Intel and AMD (`x86_64-pc-windows-msvc`). Windows 10 has no tests, as GitHub has no such machine; Weave is used on one computer with 22H2. ARM is under "Later".
- **Our own code** (#59, #60): nothing is ported and no GPL dependency is added. TwinDesk only shows which problems exist. Its `windows/test` and
  `windows-helper/test` are n/a, except as a list of cases for gate 0.

## What people see

| | |
|---|---|
| Install | one file, `deskweave-windows-x86_64.exe`, double click. No administrator, no questions. It goes to `%LOCALAPPDATA%\Programs\Weave` |
| Start | "Weave" in the start menu. "When you log in" in the settings starts it with the computer |
| While it runs | an icon beside the clock, with the menu of Linux: who is connected, pause, open the window, quit |
| Update | install the new file over the old one. The installer first ends the daemon in the orderly way and closes the window: an open window locks its own file (R8) |
| Remove | Settings, Apps. Daemon and window are closed, and the value that starts Weave at login goes, too. Settings, keys and paired devices stay, as on the other systems; the page names the folder |

### The first start, honestly

| What Windows shows | When | What to do |
|---|---|---|
| The browser may say that the file is not often downloaded | download | keep it, after checking where it comes from |
| **"Windows protected your PC"** | first start of the unsigned installer, and again with **every** new version | "More info", "Run anyway". An organisation can forbid that |
| **Smart App Control blocks it, without "Run anyway"** | Windows 11 computers on which it is on | nothing. Weave does not run there until it is signed. We say so, and never advise turning it off |
| **The question of the firewall** | the first start of the daemon | allow *private* networks. This needs an administrator's yes |

- **Without the yes to the firewall,** Windows makes rules that block Weave, also if a user without administrator rights presses "Allow". Then nobody
  finds this computer, and files sent from here are not fetched. If nothing is found, the app says: "Use the same Wi-Fi or router, and let Weave
  through the firewall." We set no rule ourselves, as on Linux and Mac. The question does not come on
  GitHub's machines (R2), so its wording is checked by hand.
- **What signing costs.** Nothing is bought. A paid certificate would not even remove the first warning: Microsoft says that a new signed file is
  warned about, too, until enough people have used it. But a signature is what Smart App Control wants, and it carries the good name to the next version.

| Way | Price | For us |
|---|---|---|
| Unsigned | nothing | **every release so far** |
| [SignPath Foundation](https://signpath.org/terms) | free for open source | **waits for the owner.** A project must already be released, and be known a little. Their name stands as the publisher. Needs a page "Code signing policy" and a person's yes for each release. GPL is fine. They may say no |
| Microsoft Store, as MSIX | free for one person in most markets; Microsoft signs, no warning at all, updates included | the owner decides: an account with an identity card and a photo of the face. Another kind of package, see "Later" |
| Microsoft Artifact Signing | from 9.99 dollars a month | a single person must live in the USA or Canada |

### What does not work, and what we say

| What | What we do |
|---|---|
| **A program that runs as administrator is in front** (Task Manager, an installer) | Windows keeps an ordinary program away from it. `SendInput` even reports success while nothing happens, and neither the hooks nor raw input hear a key or the mouse (R4, R10). So Weave looks at the program in front, which it may (R4). Driving: the pointer does not cross, or comes home. Driven: control goes back. The app: "An administrator's program is in front there" (or "here"), and what to do. |
| **"Do you want to allow this app …" and the lock screen** | They are on a desktop that only Windows itself may use. The pointer comes home, and all keys that we pressed are let go. "It is locked, or asks for permission. Answer there, with its own mouse." |
| Ctrl+Alt+Del, Win+L | always act on the computer with the keyboard. Win+L locks it, so the pointer comes home |
| Remote desktop into this computer | clipboard and files work. Of mouse and keyboard the app says "Somebody uses it from far away" |
| Windows keeps the port of the search (UDP 1716) for itself, or another program has it | Weave runs without hearing the search of others, and the app says so (19a3) |
| No mouse at this computer | Windows may show no pointer while Weave moves it. The window of the other computer says what to do (part 5). Weave does not change the settings of Windows for it |

**Who says it.** The window of the computer that drives, because there somebody is waiting: it hears the reason in `return` (part 5). The other one writes it into its log and shows it in its
window. No pop-up. Afterwards nothing comes back by itself: whoever wants to go on pushes over the edge again. If the reason still holds, the pointer stays at home and the
sentence stands there again.

**Decided: nothing here gets around that.** No administrator rights, no service that runs as the system, no driver, no `uiAccess` (Microsoft keeps
that for assistive programs), no advice to turn a protection off.

## The parts

Each is one PR, tried by CI, and from 19c on each leaves the programs as a file to try. New files are named `windows*.rs`, so that CI knows them.
Lines are guesses, with tests. Bytes are what the daemon grows, also guesses where no run is named.

| Part | Done when | Files | Windows calls | Lines | Bytes |
|---|---|---|---|---|---|
| **19a** The core runs | daemon and command find, pair and ping a Linux computer | `deskweave-core/{paths,pipe}.rs`, `control/mod.rs`, `daemon.rs`, `fsutil.rs`, `policy.rs`, `netwatch.rs`, `netif.rs`, `identity.rs`, `discovery.rs`, `mdns.rs`, both programs in `bin/` | named pipe, security descriptor, `RegGetValueW`, `NotifyUnicastIpAddressChange` | 600 | 2.03 MB in all (R6) |
| **19b** CI and budgets | the shared tests pass there, sizes and memory have limits | `tests/common/`, `scripts/budget.ps1`, `ci.yml`, `ci_plan.py`, `architecture.md` | none | 450 | 0 |
| **19c1** Programs of Windows | the daemon opens no console and writes a log; icon, name and version | `windows_log.rs`, `deskweave/build.rs`, `packaging/windows.*`, `pipe.rs` (`shutdown`) | `GetFileType`, `SetEvent` | 350 | 21 KB, 16 of them the icon |
| **19c2** The window | it opens, pairs and changes settings | `deskweave-ui/src/{daemon,chooser,drag,main,words}.rs`, `build.rs`, a manifest | pipe as in 19a, `IFileOpenDialog`, `SHOpenFolderAndSelectItems` | 650 | window 5.7 MB (R6) |
| **19d1** One menu for two systems | nothing new | `icon_view.rs` (out of `icon.rs`), `tray.rs` | none | 60 | 0 |
| **19d2** Icon and pop-up | closing the window leaves an icon; logging out ends it cleanly | `windows_{thread,icon,start}.rs`, `tray.rs`, `features.rs` | `Shell_NotifyIconW`, a hidden window, `WM_ENDSESSION`, `CreateProcessW` | 800, tests 600 | 65 KB |
| **19d3** Start at login | the switch works | `windows_login.rs`, `login.rs` | `RegSetKeyValueW`, `RegGetValueW` | 170, tests 100 | 2 KB |
| **19d4** After sleep | all is connected again | `windows_netwatch.rs`, `netwatch.rs`, `devices.rs` | `PowerRegisterSuspendResumeNotification` | 80, tests 70 | 1 KB |
| **19a3** A port that is refused | UDP 1716 is taken: the daemon runs, says so, and is found all the same | `daemon.rs`, `control/settings.rs`, `words.rs`. All systems | none | 60, tests 60 | 1 KB |
| **19e** Clipboard | text and pictures both ways, secrets left out | see "19e, the clipboard" | `AddClipboardFormatListener`, `OpenClipboard` and its family | 550, tests 450 | 200 KB |
| **19f1** Files | send and receive single files | `files/{disk,name,windows}.rs` | `CreateFileW`, `GetDiskFreeSpaceExW` | 500 | 150 KB |
| **19f2** Folders | send and receive folders, and nothing gets out of them | `files/{windows_dir,windows,disk,mod,send,name}.rs`, `features.rs`, `words.rs` | `GetFileInformationByHandleEx`, `NtCreateFile` and `NtSetInformationFile`: the plan in part 9 did not hold, see there | 500, tests 550 | 26 KB, measured |
| **19f3** Files and a short break | several files arrive although the link was new for a moment | `files/{send,mod}.rs`. All systems | none | 90, tests 100 | 1 KB |
| **19g1** Being driven | a Linux computer moves, clicks and types here, in the tests. In the program that people can try, **neither switch for the mouse is there** | `kvm/{mod,windows,windows_keys}.rs`, `windows_library.rs` (moved, see 19e), `features.rs` | `SendInput`, `EnumDisplayMonitors`, `GetSystemMetrics`, `GetAsyncKeyState` | 580, tests 1100 | 164 KB (measured), most of it shared code that Windows did not have |
| **19g2** Who is here comes first | a hand here takes over; more rights, lock and remote desktop give a reason. **Then the switch for being driven appears,** the one for driving not yet | `kvm/{windows_watch,windows,mod,sending,capture}.rs`, `pipe.rs`, `features.rs`, `protocol.md`, `{words,answers}.rs` | raw input, `GetTokenInformation`, `SetWinEventHook` | 520, tests 300 | 20 KB |
| **19g3** Caps Lock agrees | capitals come out right although Caps Lock was on at one computer and off at the other; see part 5 | `kvm/{windows,mod,sending,receiver,x11,x11_capture,macos}.rs`, `protocol.md` | `GetKeyState` | 100, tests 260 | 0.5 KB, measured |
| **19h0** One core for "we hold the keyboard" | nothing new for people; Mac and Windows share the rules | `kvm/hold_core.rs` (new), `kvm/{mac_core,macos_capture}.rs` | none | 350, about as many go | 0 |
| **19h1** Driving, the rules | the part of Windows without Windows: decides for each event; tested on Linux, too | `kvm/windows_core.rs` (new), `kvm/{windows_keys,hold_core,mac_core}.rs` | none | 380, tests 520 | 0; it comes in with 19h2 |
| **19h2** Driving others | the pointer leaves over the edge and comes home; no old step goes across; killed and hanging programs free the mouse. **The switch is still not there** | `kvm/{windows_capture,windows_input}.rs` (new), `kvm/capture.rs` | raw input, `SetWindowsHookExW`, a tiny window | 850, tests 1000 | 23 KB |
| **19h3** Always home | a lost hook, more rights, lock, sleep, our own menu, fast mice. **Then the switch for driving others appears** | `kvm/{windows_capture,windows_watch}.rs`, `features.rs` | none new: the news of 19g2 | 450 | 10 KB |
| **19i** Installer and release | a double click installs, updates and removes it. `WINDOWS` in `release.py` puts it into a release, from 0.2.0 on | `packaging/windows.nsi`, `packaging/windows-installer/`, `scripts/{windows-installer,try-windows}.ps1`, `ci.yml`, `release.yml`, `release.py`, `install.md` | only in the installer | 580, tests 350 | 0 |
| **19j** Dragging files over the edge | later, after the first Windows release; begins with a try, like 07c | `kvm/windows_drag.rs` | `RegisterDragDrop` | 450 | 20 KB |

**19a was two PRs:** 19a1 the control pipe with its tests, 19a2 the daemon and all the rest.

**Order.** 19e, then 19f2, 19g1, 19g2, 19g3, 19h0, 19h1, 19h2, 19h3. 19i was made beside 19h. After 19h3 comes the first Windows release, and 19j after it. In parallel, because they touch other files: 19a3 and 19f3
beside 19e, 19h0 beside 19f2 or 19g1. What has to be true: 19h0 before 19h1; 19g2 before 19h2, which uses its news; 19a3 and 19f3 before the release.

**What was split in revision 3, and why.**
- **19g into two.** 19g1 is what Windows does with input, 19g2 what ends it. 19g1 alone would leave a person at this computer without a way to take the mouse back.
- **How a switch stays away.** The tests and the program to try are built from one list, `WINDOWS_FEATURES`, and 19g1 puts `kvm` into it. So on Windows `KVM_RECEIVE` counts as "not built" until 19g2, and `KVM_SEND` until
  19h3, except in debug builds (`debug_assertions` in the line `built` of `features.rs`). CI tests debug builds; people get a release build. 19g2 and 19h3 each took one of these conditions away.
- **19h0 out of 19h1.** Mac and Windows need the same rules for "we hold the keyboard". Written twice, each mistake is repaired twice. See part 6.
- **19a3 and 19f3** are small, belong to all systems and hold up nobody.
- The files on Windows are in `files/windows.rs`, where 19f1 left the empty places `Walk` and `Tree` for folders. 19h2 and 19h3 stay two: Windows needs more guards than a Mac.

**Crates.** `windows-sys` 0.61.2, already in the tree through tokio and `socket2`: only declarations, so it costs nothing by itself. The window has the
crate `windows` 0.62.2 through Slint, and uses that for the file dialog. New in the daemon, only on Windows: `png` 0.18.1, which the tests of the window use
already (19e). New for building only, 19c: `embed-resource`, for icon, version and manifest; its version is pinned there. Of the C runtime, `vcruntime` is linked in, as a computer
without Visual Studio or a game may lack it. The rest (`ucrt`) is a part of Windows 10 and 11. Other libraries come only from the folder of Windows, not from the one of the program: anybody can put
something into Downloads. `budget.ps1` checks both. `if-addrs`, `ring`, `rustls`, `rcgen`,
`socket2` build as they are.

### 19e, the clipboard

This was written before the code. The tests that only Windows has are in `tests/clipboard/windows.rs`, and the limits of today in `scripts/budget.ps1`.

**Done when:** on Windows, "Clipboard" can be turned on in the window. Text and pictures that are copied here arrive at a Linux computer, and the other way round. Passwords marked as such stay here. A
program that hangs, or that blocks the clipboard, stops neither the daemon nor the icon. All limits below hold in CI.

**Not in it:** copied files, formatted text, the news of crossing for driving from here (19h2 calls the same function).

| File | What |
|---|---|
| `clipboard/windows.rs` (new, about 420 lines without tests) | the thread, its window, reading, writing |
| `clipboard/dib.rs` (new, about 130 lines) | bitmap to PNG and back, on plain bytes, safe Rust. No call of Windows, so its tests run on Linux, too |
| `clipboard/mod.rs` | `Backend::Windows` in the functions of `Backend`; `look_again()`, which does nothing elsewhere; `DESKWEAVE_TEST_NO_CLIPBOARD` counts on Windows, too, because all programs there share one clipboard |
| `clipboard/controller.rs` | on Windows the loop of Linux. One branch more, only there: when `registry.driven` changes, it leaves the inner loop (`next_change` holds the backend), calls `look_again()` and keeps `held`. The way of a command would throw away a picture that waits its 300 ms |
| `windows_library.rs` (new, moved) | `has_all` out of `windows_thread.rs`, with the list of libraries as it is today; the clipboard asks only for `user32.dll` |
| `build.rs`, `Cargo.toml`, `lib.rs` | `/DELAYLOAD` also for `clipboard` alone; `png` 0.18.1 only on Windows and only with `clipboard` (elsewhere only for the tests of `dib.rs`); `Win32_System_DataExchange`, `Win32_System_Memory` |
| `words.rs` | the clipboard comes back into the sentences that leave it out on Windows today (`JUST_CONNECTED` and what stands beside it) |
| `ci.yml`, `ci_plan.py`, `budget.ps1` | `clipboard` in `WINDOWS_FEATURES`; `clipboard/windows.rs` starts only the Windows jobs, `dib.rs` also `linux-tests`; `tests/clipboard.rs` starts the Windows jobs, too; the new measurements |
| `scripts/windows-tests.ps1` | runs `--test clipboard` and `--test windows_clipboard` on their own, with `DESKWEAVE_TEST_CLIPBOARD=windows` and `--test-threads=1`, as the Mac does. In these two runs a line with `skipped (` is an error: today's check does not see it |
| `architecture.md` | the thread `clipboard` in exception 5; section 8, the row of the clipboard; section 9, the numbers |

**The functions of `clipboard/windows.rs`:**

| Function | What it does |
|---|---|
| `WindowsBackend::open(images)` | starts the thread and does not wait for it. If it cannot work, `has_ended` says so. While it lives, a thread holds a lock; a new one first waits for that lock. So after a thread that hung, the next one starts by itself |
| `next_change`, `has_ended`, `close` | as on X11. `next_change` only waits at a channel, so nothing is lost when it is dropped. `close` waits 1.5 s at most, then the thread is left alone. It also sets a flag, and the thread looks at it when it gets the lock and before each read and write: a thread that waited or hung does nothing any more once the clipboard is off. If the thread cannot start, `next_change` reports an empty clipboard once and then waits for ever, as on X11 |
| `set_text`, `set_image`, `look_again` | the first two put the content into a slot, where a newer one replaces the older one, and post a message. `look_again` only posts a message of its own |
| `run` | the window (`HWND_MESSAGE`); takes the number of the clipboard **before** it listens, and does not read what is there: that may be an old password, or something from a pause; then `AddClipboardFormatListener`, one look into the slot, because a text can come before the window is there, and the loop of messages; at the end `RemoveClipboardFormatListener` and `DestroyWindow` |
| `look` | the one way to a change, 100 ms after the news (`SetTimer`): right after it, access is [sometimes refused](https://learn.microsoft.com/en-us/answers/questions/1327362/wm-clipboardupdate-issue), and the three messages of one copy become one. The same number as last time: nothing. The owner is our window: only remember the number. Else `read` |
| `open_clipboard` | five tries in 100 ms, then one each second (`SetTimer`), ten times; then one line in the log. For reading: until the next change. For writing: the content is dropped. There is one timer for both, and the write goes first: otherwise two computers could swap what they hold |
| `read` | first asks the owner whether it lives (`SendMessageTimeoutW`, `WM_NULL`, `SMTO_ABORTIFHUNG`, 200 ms). No answer: do not open, and try again as `open_clipboard` does. Then text, `PNG`, `CF_DIBV5`, the first that is there; after a NULL it asks for no other. Copies while the clipboard is open, works on it when it is closed. The number is taken after the last `GetClipboardData` and **before** `CloseClipboard`: our own reading can raise it. Any mark of secrets: the content goes on with `concealed: true`, and the shared code decides (`sendConcealed`) |
| `write` | prepares all memory first, so that a failure leaves the old content; `OpenClipboard` **with our window**, else [the content has no owner and is refused](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-openclipboard); `EmptyClipboard`; text with `\r\n`, never `\r\r\n`, or `PNG` and the promise of `CF_DIBV5`, from which Windows makes the other bitmaps; the mark "not to the cloud". At the first try it remembers the number. Once the clipboard is open, and before `EmptyClipboard`, it compares: another number, and the owner is not our window, means that somebody has copied here. That is newer, so the content is dropped. The news of it comes too late for this |
| `render`, `forget` | `WM_RENDERFORMAT`: makes the bitmap, does not open the clipboard. `WM_RENDERALLFORMATS` before the window goes: opens it, and only if we still are the owner. [`WM_DESTROYCLIPBOARD`](https://learn.microsoft.com/en-us/windows/win32/dataxchg/wm-destroyclipboard): somebody else has copied, so the PNG we kept is freed. It also comes during our own `EmptyClipboard`: no borrow and no lock may be held then |

**Limits.** The sizes are guesses until the first build; CI then gets the measured value with the rule of "Features and budgets".

| | Limit |
|---|---|
| Size of the daemon | the limit today is 2,293,760 bytes. A guess: 200 KB more, for the shared part that Windows did not have, our own and `png`. **More than 300 KB: stop and look what it is,** before the limit is raised |
| Memory, clipboard on for a device that is away, icon off | the thread lives, as on Linux: 300 KiB private more than "icon off", a guess. `budget.ps1` gets a daemon for it, made like the one that may receive files. shell32 must not be loaded |
| Processor time | the thread sleeps: 0 ms in 30 s. In CI 20 ms, as in the other rows |
| Text | 262,144 bytes in UTF-8, as elsewhere. The size that the heap tells is looked at first (`HeapWalk`; a wrong number in place of memory ends the process in `GlobalSize`): beyond 1,052,672 bytes nothing is copied (four times that, because letters have two bytes and line ends two letters there, and 4 KB, because Windows rounds up) |
| Picture as PNG | `maxImageMB`, 10 at first |
| Picture unpacked | new: 40 million pixels, four bytes each, so 160 MB for a moment. Three screens with 4K have 25 million. Without a limit, a PNG of a few KB could ask for gigabytes. Beyond it: from here nothing is sent; to here only `PNG` is offered, no bitmap |
| Memory for a picture | two unpacked copies for a moment, up to 320 MB: that of Windows may not be used after `CloseClipboard`. `png` reads and writes row by row and adds none. How soon the daemon is small again is measured (a guess: 2 s) |
| A program that hangs | if it hangs only after it has answered us, `GetClipboardData` waits [up to 30 s](https://devblogs.microsoft.com/oldnewthing/20220608-00/?p=106727), and in that time no program can copy or paste. Any program that pastes there would do the same |

**Tests.**
- *Everywhere (`dib.rs`):* 24 and 32 bits, rows from below and from above, the short and the newest header, colour masks, a width whose rows need filling, numbers that lie (width 0, 2^31, more rows than
  bytes), 40 million pixels and one more. 32 bits that call the fourth byte unused: if it is 0 everywhere, the picture is opaque; if not, it is transparency (a guess from reports; by hand with real programs).
- *In CI on Windows,* in `tests/clipboard.rs` with a mode `windows` that uses the calls of Windows itself, and what only Windows has in `tests/clipboard/windows.rs`: text both ways with line ends and characters outside the first 65,536; a picture both ways; each of
  the four marks; the largest text and picture; 50 copies in a row, the last one arrives; what came from a device does not go back; what is the same is not written again.
- *At the start:* what was in the clipboard before goes to nobody.
- *Two programs of our own in the test:* one holds the clipboard open for 300 ms (the change arrives with the next try) and one for ever (the daemon answers, the icon too, and the next copy after its end arrives). One
  that owns the clipboard and never answers: others can still open the clipboard. One that hangs only when it is asked for the content: after 30 s all goes on, also after off and on in between.
- *A write that waits:* the clipboard is held, a text comes from a device, then the program that holds it copies something and lets go: the copy stays, also when our next try comes at once, before `look`. Without that copy the text is there after the release.
- *A read and a write that both wait:* afterwards both computers hold the same.
- *Off while a thread still waits for the lock,* and on with a text at once: the first one never opens a window, and the text arrives.
- *A change that Windows does not tell:* a unit test in `windows.rs`, because `kvm` is not built there yet: no listening, a copy, nothing comes; after `look_again` it comes, once. The branch in the controller is tested in 19g2.
- *The end:* a bitmap of us can be pasted after `deskweave stop`. Off and on 100 times: as many handles (`GetProcessHandleCount`) and windows as before.
- *Off:* if no device may use the clipboard, and the icon is off, user32 is not loaded (`budget.ps1`).
- *By hand, in the window, few steps:* a screenshot with Win+Shift+S to the other computer and back into Paint and an Office program; a password manager; Win+V shows what came, once; a large picture while the
  mouse moves.

**First, in this order:** the shared part builds with `clipboard` on Windows and its size is measured; one try whether a window that only gets messages hears of the clipboard (widely done, not promised by
Microsoft; else a hidden one like that of the icon); then text, then `dib.rs`, then pictures.

## The hard points

### 1. Control socket: a named pipe

`\\.\pipe\deskweave-<SID of the user>`. With `DESKWEAVE_RUNTIME_DIR` set (tests), a name made from that folder.

- **Why no Unix socket?** Windows has them, but tokio does not offer them there, and Rust's own are not stable. tokio has named pipes, with what we need.
- **Rights:** `O:<user>D:P(A;;GA;;;<user>)` and "no remote clients". Another user is refused (R2). The default is not enough: with it, another user **can
  open our pipe for reading** (R2). An administrator can take over anything, like root on Linux.
- **Both sides check.** Somebody else could own the name first. The daemon makes the *first* instance, or stops. The command and the window look at the owner of
  the pipe before the first word, and connect so that the other side may not act in their name (`SECURITY_IDENTIFICATION`).
- **The command and the window** use blocking reads with a time limit. A plain `File` on a pipe has none, so `pipe.rs` wraps an overlapped read and write,
  about 120 lines, for both. `shutdown`, which `leave()` in the window needs, is an event that all clones share (19c1).

### 2. One daemon for each user

The first instance of the pipe is the lock: a second daemon gets "access denied" (R1) and ends with code 3, as today. Nothing stale is left after a crash.
A second person who is logged in has a daemon of their own; port 1716 is taken then, and the next free one is used, as today.
Started "as administrator" it refuses to run: every ordinary program of the user could tell it what to do.

### 3. Private files, settings, policy

- **One folder:** `%LOCALAPPDATA%\deskweave`, for keys and settings. Not the "roaming" one, which organisations copy to a server.
- **Rights:** what is made there belongs to the user, the system and the administrators (R2). That fits `0700`. `ensure_private_dir` also sets exactly these three, so
  that a folder chosen by a variable is private, too. If it belongs to somebody else, the daemon does not start. Programs with "low integrity" cannot read it. Encrypting with the password of the user is not needed: programs of the same user could read it anyway.
- **Replacing a file** by a rename works, also while it is open (R2). A folder cannot be flushed there (R2), so that step is left out.
- **Policy:** the registry, `HKLM\SOFTWARE\Policies\deskweave`, list `Off`. Only administrators can write there, and it is the place their tools know. No check of
  owners and rights is needed, as a file would. Something of a wrong kind in it turns everything off, as today.
- **Ports:** on Windows `SO_REUSEADDR` lets another program take a port over. So the TCP port gets `SO_EXCLUSIVEADDRUSE`. Only the two UDP sockets for
  discovery stay shared; what comes in there is not trusted anyway.
- **A port that Windows refuses (19a3).** For TCP the daemon tries 1716 to 1764 and takes the first free one. But if UDP 1716 was refused, before 19a3 it wrote one line into the log and **ended**, on
  every system. The icon never came, and nobody learned why. This happens when another program holds the port for itself, or when Windows has set it aside. People report the
  second for computers with Hyper-V, WSL or Docker, which set aside whole blocks, and other ones after each restart.
  - *What people notice:* Weave runs. If nothing is found, the app says: "Another program here uses port 1716." This computer does not hear when others search. It can
    still be found, or connect by address. Found, because it announces itself at the start, when the network changes and when somebody searches here, and mDNS (port 5353) still hears.
    A phone without mDNS that comes later is found only after a search here.
  - *How:* if `bind_listen_socket` fails, take `bind_send_only_socket`, which is there already for port 0, with one warning in the log. `status` gets `udpBlocked: true`, but not with port 0, which the tests choose on purpose. No second port and no new try by
    a timer: others only call 1716. The next start tries again.
  - *If all 49 TCP ports are refused,* the daemon ends with a line in the log, and that stays: others do not accept a port outside of 1716 to 1764. No report of this was found.
  - *Test:* another socket holds the UDP port with `SO_EXCLUSIVEADDRUSE` (on Linux: without `SO_REUSEADDR`); the daemon starts, says `udpBlocked`, and a second daemon finds and pairs it. *By hand:* nothing. On a
    computer with Hyper-V, `netsh int ipv4 show excludedportrange protocol=udp` shows what is set aside.
  - Two people logged in at once: both daemons may open UDP 1716, because both share it. Which one hears a call is [not certain, says Microsoft](https://learn.microsoft.com/en-us/windows/win32/winsock/using-so-reuseaddr-and-so-exclusiveaddruse); mDNS makes up for it.

### 4. Threads

tokio sleeps in one call of Windows, and a message loop in another. They cannot share a thread without polling. So, named exceptions in `architecture.md`:

| Thread | Lives while | Does |
|---|---|---|
| `windows` (19d2) | the icon is on | a hidden window: icon and its menu, end of the session. It only wakes the daemon |
| `clipboard` (19e) | a paired device may use the clipboard, as on Linux, also while it is away | a window that only gets messages: hears of changes, reads, writes, makes pictures |
| `input` (19g2, 19h2) | a neighbour is open, the pointer is away, or this computer is driven | raw input, the hooks, and all news that brings the mouse home: program in front, desktop, lock. Nothing else, because all input of the computer waits for it |

`SendInput` is called on the thread of the daemon, never on `input` and never inside a hook: all input of the computer would wait for our own.

**`input` is two threads that take turns** (19h2): one while this computer is driven, one while it may drive. They hear different things: who is driven looks for a hand and the emergency keys, who drives needs the hooks and hears no keys at home. They never live at the same time,
because Windows gives the raw input of a mouse to one window of each program. So the next one waits until the last one has given it back. Both use `kvm/windows_input.rs`. *Test:* driving and being driven change 100 times (tried; 10 times in CI).

**Why three.** The shell can be slow to answer about the icon: meanwhile the mouse would stand still, and the news would come too late. The clipboard can hang: the program that copied has to
answer, and it may not. Revision 2 had the clipboard on `windows`, and reading in the blocking pool. With a thread of its own the icon never waits for it, a program that pastes never waits for the
shell, no pool is needed, and with the icon off shell32 is not loaded. What `input` does
worked together on one thread, with a window that only gets messages; the news was there in the same moment (R9). All three sleep. A thread with both hooks
costs about 30 KB (R1). Without these features the daemon has **one** thread (R5). A few threads of Windows itself come at the start and go after a while.
The window of `windows` is a real one, because a "message-only" window gets no broadcasts.

### 5. Being driven (19g)

**19g1: input**

- **Keys** go in by place, as scan codes, so the layout of this computer decides, as everywhere. The codes come from [Microsoft's table](https://learn.microsoft.com/en-us/windows/win32/inputdev/about-keyboard-input). Each repeat of the sender is sent.
  The traps in it, one line each in the test: Num Lock is `0x45` and not extended, Pause is a chain of three bytes, Print Screen is `0xE037`; the extra keys of Japanese (`0x70`, `0x73`, `0x79`, `0x7B`, `0x7D`) and Korean keyboards
  (`0x72`, `0x71`), which report only being let go there. `SendInput` has no form for the chain of Pause: it goes in by its number in Windows, down and up at once like the real key, and with Ctrl as Break (R12). The keys for power, sleep and
  waking do nothing here: the computer of the keyboard acts on them.
- **Motion:** Windows applies its own acceleration to injected steps: 10 became 8, and 50 became 88 (R1). The sender has done that already. So we add up the
  place ourselves and send it as an absolute position on the whole desktop (`MOUSEEVENTF_VIRTUALDESK`). CI checks that each pixel is hit. Fine and sideways steps of the wheel and the two buttons at the side go in, too.
- **Our mark** is a number in `dwExtraInfo`. The hook sees it (R1), and it arrives in raw input for keys, motion and buttons (R9). So our own input never takes control back. What does not carry it is the hand of somebody here, and takes control back. "No device" is no
  sign for that: a touchpad may have none either, says Microsoft.
- **Swapped buttons.** *Noticed:* somebody has the mouse of this computer set for the left hand, and a click from far away opens the menu instead. People report that of two other programs. *Rule:* the main button
  of the one who holds the mouse is the main button here. It is swapped once, by whoever holds the mouse. *How:* Windows swaps injected buttons as well (R12). So `GetSystemMetrics(SM_SWAPBUTTON)` is asked at each press **and at each
  release**, and the other button is sent. The setting can change in between, and after a change from the left hand to the right one Windows takes the first release for the other button, and only the next one for the right one (R12).
  So after each release we look, and send the same again if the button is still down. *Test:* `SwapMouseButton`, clicks, and our test window gets the main button; a change while a button is down, in both directions; then the setting is put back.
- **Only our own keys are let go.** `receiver.rs` does that already: it remembers what it pressed, and releases exactly these. The Windows side must not add a "let go of Shift, Ctrl and Alt to be safe": somebody
  here may be holding them. *Test:* the test holds Shift with input without our mark, the session ends, and Shift is still down (`GetAsyncKeyState`). *Limit:* Windows has one state for each key. If both hold the same Shift, it is up when we
  let go.
- **One failed step does not end the link.** *Noticed otherwise:* the mouse stops for good because Windows refused one step. `apply_ops` ends all sessions if the backend reports an error. So the
  Windows side reports none for a step that [`SendInput`](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendinput) did not take (it returns how many it took): it drops and counts it, one line in the log each minute at most.
- **A release that had no effect is tried again,** once a second, until the key is up. `SendInput` does not tell: while a program blocks all input (`BlockInput`) it reports success and does nothing (R12), although Microsoft's page says
  otherwise. So after each release `GetAsyncKeyState` is asked whether the key is still down. This goes on when being driven is turned off meanwhile; when the daemon ends, it waits 2 s for it. The list of these is one for the program, so
  that a new press counts also after being driven was turned off and on.
- **A key is let go by the number that went down.** *Noticed:* Num Lock is on, somebody holds Shift and 4 on the number pad, and lets go of Shift first: the arrow stayed down for ever. The same place has another number then, and also after a
  change of the layout. *How:* at the press we note which number went down: that of the layout, or the digit of the number pad. After the release by place, each of them that is still down is let go by its number.
  *Test:* `BlockInput`, all is let go from there, and it is up after the block; the desktop is changed (as with the lock), one step is refused, and the next one after it arrives.
- **What R12 said:**

| Question | Answer |
|---|---|
| Are injected buttons swapped? | yes, also the state of the buttons |
| Which program counts, the one in front or the one under the pointer? | the one **in front**. If it has more rights, nothing at all works, wherever the pointer is: no step, no key, no wheel, and `SetCursorPos` fails, too. `SendInput` says "done". If such a program is only under the pointer, the pointer moves, keys go to the program in front, the wheel turns there, and a click is lost |
| `GetKeyState` on a thread without messages | is right, at once, for Caps Lock: with and without a message queue, and on a new thread |
| `SM_MOUSEPRESENT` | 1. GitHub's machines have a "HID-compliant mouse". A computer without one is tried by hand |
| When is a step done? | when `SendInput` returns: 400 keys and 200 places were there at once |
| Which place hits a pixel? | the middle of the pixel, `(2 * pixel + 1) * 32768 / width`: all right at 13 sizes of the screen from 640 by 480 to 1920 by 1080. Without the middle, almost all were one too low |
| Another desktop is shown, as by the lock | `SendInput` takes nothing (error 5), `GetCursorPos` fails, and Windows lets go of all keys and buttons itself: after coming back, nothing is down |
| A program blocks input | see above |
| The hook of another program hangs | each step takes 300 ms, of our steps as of those of the real mouse, and Windows throws that hook out after 17 of them, about 5 s (measured on Windows Server 2025). One that takes 250 ms for each step stays for ever. So a step that took more than 100 ms is the last one of its packet; only what lets something go still follows, and the move right before a button goes up. What waited for more than 5 s is not done any more: the pointer goes home, as on GNOME and KDE |
| Does it count as use of the computer? | yes, `GetLastInputInfo` starts at 0 again, so nothing more is needed to keep the screen on |
| Print Screen | programs hear only that it is let go. After it another window was in front, probably that for screenshots |

**19g2: who is here comes first**

- **Who notices local use?** Raw input of mouse and keys, only while driven. It reports and holds nothing up. The rules are those of all systems: the mouse takes over at once, a bump does not, and what is typed goes to the program here; of the keys only Ctrl+Alt+Windows+Esc ends it.
- **The program in front** is looked at when it changes (`EVENT_SYSTEM_FOREGROUND`), not by a timer. The news comes to an ordinary
  program also when the other one has more rights (R9, R10). If it has more rights than we do, `return` is sent, with a new
  optional word `why`, so that the other window can say it. Older versions ignore it. The words: `raised`, `locked`, `remote`; the sentences are under "What does not work".
- **An `enter` while the reason holds** is answered at once with `return` and the same word. So nobody has a pointer that is nowhere.
- **What was pressed before.** An administrator's program comes to the front while the other computer holds Shift: our release goes nowhere, and `SendInput` does not tell. `GetAsyncKeyState` lies then: it says that Shift is up,
  while the program with more rights sees it down, and so do we when an ordinary program is in front again (R13). So as long as the program in front has more rights, the list of 19g1 is kept and nothing is sent. *Test:* with a daemon that has fewer rights than the test.
- **The news is not always there.** Once in four changes an administrator's program came to the front and `EVENT_SYSTEM_FOREGROUND` did not come (R13). So the daemon looks once more whenever the other computer asks whether it is there: 4 times a
  second, with no timer of our own. That also finds a remote desktop, so `WTSRegisterSessionNotification` is not used: the change of the desktop came before its news of the lock on both systems, and a library less is loaded.
- **No mouse here, no pointer.** Windows hides the pointer when there is no mouse. If `GetSystemMetrics(SM_MOUSEPRESENT)` is 0, the answer to `enter` (`deskweave.kvm.lane`) says so with an optional `"mouse": false`, and the window of the other computer
  says: "Its pointer may be invisible. It has no mouse. Plug one in there, or turn on Mouse Keys: Settings, Accessibility, Mouse." Microsoft
  [advises the same](https://learn.microsoft.com/en-us/windows/powertoys/mouse-without-borders) for its own program. We do not turn Mouse Keys on ourselves: it is a setting of the user, and reports about what it does do not agree.
- **Caps Lock agrees.** *Noticed otherwise:* it is on at home and off there, so capitals come out the wrong way round. *How:* `enter` gets an optional `"capsLock": bool`. Before the first key the driven computer taps its own if it differs. It is a part of its own (19g3), because it touches all systems.
  Coming home changes nothing at home. Who does not know it leaves the field out: Wayland, and older versions. Told by: the state of the pointer on X11, the flags of an event on a Mac, `GetKeyState` on Windows (19h2). Used by: Windows and X11, and a
  Mac for its own count. *Test:* on and off, on both sides: 4 cases without Windows, one with it. *By hand:* the light of a real keyboard.
  **As built:** the state counts, not the key. On X11 the server says which key is Caps Lock, so if people have made Escape or Ctrl of it, nothing is pressed, and if another key is Caps Lock, that one is tapped.
  Windows does not say it, so the first tap may reach a program that makes something else of the key. Everywhere: a tap that did not switch it is the last one until the state changes in another way. While somebody
  there holds the key, it is left alone. A driven Mac takes it over into its own count, and its light stays as it is. Not done: a Windows that is set to end Caps Lock with
  Shift, and an X11 with the Japanese layout, where the key is Caps Lock only with Shift, stay as they are.
- **What it costs** (release build, 500 moves a second for 20 s, mean of three rounds, share of one processor core; a round differs from the next by up to 1.4 %). Windows also reports the moves of the other computer to the thread. So when it has read all
  input, it rests for 10 ms. On x64: 5.2 % with the rest, 8.0 % without it, 5.0 % if nobody listens. On ARM: 7.2, 7.6 and 6.4 %. While the other computer moves the pointer, a hand here is noticed after 5 to 6 ms, at most 11.5 (40 tries on each system),
  instead of at most 1.2 ms. While it stands still: at most 141 ms in 20 s; while nobody drives: 0 ms. The program grew by 13 KB.
- *Tests:* a hand here, the program with more rights, the lock (as in R9), each with its word in `return`; an unknown word shows the general sentence. *By hand:* the real "Do you want to allow this app" and the real lock
  screen: the sentence stands on the other computer, and after the answer the pointer can cross again without touching this mouse; the screen of this computer is dark: does the first motion wake it?

### 6. Driving others (19h), and never losing the mouse

**At home** there is no hook. Raw input tells of motion, and only motion; it works in the background (R3). At the edge the pointer stands still, and the step
still says how hard somebody pushes (R3). So a hanging Weave cannot slow the mouse down at home, and no key is seen.
If `GetCursorPos` does not say where the pointer is, nothing crosses.
Each step wakes the thread, with a fast mouse 8000 times a second. So after a wake it reads all steps at once and then waits 10 ms. Limit in 19h2: **at most 2 % of one
processor core** with 8000 steps a second, nothing while the mouse is still, and the daemon is only woken at an edge. *Measured* on machines of GitHub, with injected steps and an optimised program: about 2 % or less, single measurements up to 4.7 %, and 0 while the mouse is still. The program of the tests is not
optimised: mostly up to 3.5 %, once 5.1 % on ARM. So CI has the limit 5 % and measures twice; the smaller number counts. That finds only a mistake that costs much. Two that were built in (wake the daemon, or look at the screens, at each step) cost at most 3 % more and were not noticed; the rule when to wake it is held by the tests of `windows_core.rs`. **The 2 % are meant for home.** While the pointer is away Windows asks the hook about each step, and there it costs more: 2 to 14 % with 1000 steps a second, 7 to 33 % with 8000. The machines differ by a factor of two. An office mouse has 125 steps a second, a fast one 1000.
Below 2 % is not possible there: what is left is the call for each step. (With raw input read in one go, or without it while driving, nothing gets better.)

**19h0: one core for "we hold the keyboard".** `mac_core.rs` decides for the Mac: when we take over, what is passed on, what is held back at the end, and when everything is given back because the daemon is silent. Windows needs
the same. So before 19h1 these rules get a file of their own, `kvm/hold_core.rs`, that knows only "key down", "button up", "moved", "a sign of life" and the time.
- *What people notice:* nothing.
- *How:* from the rules in 04c and in this part. About half of the lines come from `mac_core.rs`, so the new file has the same label (#59). `mac_core.rs` keeps the numbers of the Mac and translates. Two things may differ by system and are asked for once each: what happens to a
  key from home when it is let go, and how long "leaving" lasts. About 350 lines, and about as many go.
  *As built:* neither is asked for, because this part gives the same answer to both as the Mac. The hook of Windows does not mark a repeated key, so `windows_core.rs` has to tell a repeat from a press by itself. 19h1 needs a test for each of the two cases where a mistake would hurt: a letter held at home while crossing must not be typed over there and must come up at home, and a key still held after coming home must not type at home. The silence of the service is only looked at when an event comes: if the thread of Windows has to give everything back without one, it calls `lose`.
- *Test:* the tests of `mac_core.rs` stay as they are, word for word: they are the measure. Then `macos-tests`, and **on a real Mac by hand, before the merge:** cross and come back 20 times, a key held while crossing, killing the daemon.
- *When to stop:* if the shared file needs a third difference, or more than 450 lines, both keep a core of their own, and 19h1 is as large as planned before (500). The risk is high, because the Mac works today. That is why it is one PR with nothing else in it.

**19h1: the rules of Windows.** `windows_core.rs` gets each event of the hooks as Windows describes it, and the steps of the mouse at home. It says who gets the event. The shared core needed no difference between the systems.
*As built:*
- *At the edge:* `mac_core.rs` had the rules for a push at home. Windows needs the same, so they are in `hold_core.rs` now, `at_edges`, moved and not changed.
- *A repeated key:* one that is down already. So 19h2 reads which keys are down after the hooks are in and before the first event is taken, and gives their numbers to `prepare`, with `GetAsyncKeyState`. Windows has one number for two keys (an arrow and 4 on the number pad, both Enters), so a key
  with such a number counts as the one from home until it is let go. *Limit:* with Num Lock, Shift changes the number of a held key of the number pad; then that key is taken for a new one, and stays down at home until it is pressed again.
- *AltGr:* the left Ctrl that Windows adds has the place `0x21D`, and the real one `0x1D`. Microsoft does not describe it; seen on the German layout (R23). It never goes across. If AltGr was held while
  crossing, it looked like Ctrl and Alt that are held, and the shared code for hot keys counted them; so its release is told there. The same mark is on the Shift that Windows lets go for an arrow on the number pad (`0x22A`), but not when it presses it again (`0x2A`).
- *Hot keys:* the emergency keys are Ctrl, Alt, **Super** and Escape. No hot key is Ctrl, Alt and one more key, and a test says so.
- *Japan and Korea:* Windows may never say that a key was let go that switches how one types. Such a key would repeat on the other computer for ever, because the driving computer repeats what is held. So each press of these keys is one stroke.
  Keyboards from Korea only report that Hangul and Hanja are let go; Windows makes a press of that. Only injected input has shown this so far. **By hand: a real Korean keyboard.**
- *Hangul in the place of right Alt:* some Korean layouts have it there. If Windows itself calls the key Hangul, it goes across as Hangul, at once. "Right Alt twice" would hold it back, so that shortcut is not there on such a layout; the
  emergency keys are, with left Alt. Hanja in the place of right Ctrl stays right Ctrl: no shortcut holds that one back.
- *Keys without a place:* some keyboards report browser and sound keys only by their number. All others without a place come from a program and stay here, as does a character that a program types (`VK_PACKET`), and the keys for power and sleep.
- *Accepted:* a real left Ctrl that is pressed while AltGr from home is still held goes over only when it repeats.
- *Accepted:* a key that switches how one types and is still held when the pointer comes home gets through at home if it repeats.
- *Accepted:* key 255, which is no real key, may be reported without a release. Then the next crossing has to wait for 3 s.
- *Old steps:* the decision is here, too, see below. 19h2 only gives the time.
- *A lost hook* is no part of it: 19h3 decides that.

**Steps from before the crossing (19h2; the decision and its test are in 19h1).** *Noticed otherwise:* the pointer jumps on the other computer, or comes home and leaves again at once. A fast mouse has more steps waiting when we decide to cross, and they were meant for
the old place. *How:* when both hooks are in and the pointer is in the middle, the time is taken (`GetTickCount`). **Motion** that the hook reports with the [same or an earlier time](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-msllhookstruct) is not sent. Keys and buttons are
never dropped by this rule, else a letter typed at the crossing would reach nobody. The same time counts as old, because [this clock moves in steps of 10 to 16 ms](https://learn.microsoft.com/en-us/windows/win32/api/sysinfoapi/nf-sysinfoapi-gettickcount): at most that much
motion is lost. *Measured (R23):* the time in the hook has the same steps, of 15 or 16 ms. Windows takes the next step only when the hook is done with the one before, so exactly one was on its way, with an equal time. `SetCursorPos` makes no step. The
numbers start again at 0 after 49 days, so the difference is taken without looking at overflow. Raw input that is read many steps at once has no time for each; so when coming home, what is waiting there is read and thrown away before the edge counts again. *Test:* in the pure part, with times before, equal, after and across the zero, and a key at an equal time that goes across; in CI 50 steps at once
go over the edge again and again, and the first one there starts at the entry. *By hand:* a mouse with 1000 steps a second or more.

**The same at home (19h2).** *Noticed otherwise:* now and then the pointer comes home in the middle of the screen (seen in the second try, in one of 20 times). Windows moves the pointer after the hook has answered. So a step that was let through right before the pointer was put to the edge brought it back to the middle.
*How:* from the end of driving until the pointer is at the edge no step passes, and after that none with the same or an earlier time. *Test:* 20 times in CI while the mouse moves, 150 times tried.

**Clipboard at the crossing (19h2).** When the pointer leaves, `look_again` of 19e is called, before `enter` goes out. So what was copied a moment ago is there.

**Swapped buttons (19h2).** The same rule as in 19g1: the meaning goes out. The hook reports the meaning (R23), so nothing has to be done.

**Scroll Lock at home (19h2).** On Linux its key locks the pointer. Windows does not tell us which keys are pressed at home, so there it counts whether Scroll Lock is on, as its light shows. While driving it is the key, as everywhere.

**19h2 as built.** `windows_capture.rs` is the part with Windows, `windows_input.rs` the thread.
- The thread takes everything in one go, without reading a message in between: hooks in, held keys, pointer to the middle, tiny window, time. So no event can come between two of these steps.
- The pointer comes home, and the hooks stay 20 ms longer, or until what is held is let go. Then they are out, and raw input counts again.
- A step wakes the daemon only if none has done it for 2 ms, because moves go out at most that often. This also counts while an earlier step still waits: the timer of Windows alone would wake it only each 16 ms, and the pointer over there would jerk (*measured* with 1000 steps a second: 62 to 69 moves arrive instead of about 355). Each time it was woken it looks once more by itself, for the last steps. Keys, buttons, the wheel and the way home always wake at once. That saves up to half of the cost.
- Windows keeps at most 10,000 messages for a thread. If it refuses the one that sends the pointer home, the daemon takes the hooks out at once, or the thread puts the pointer home itself. Without that no step would ever get through again. *Test:* CI fills the queue.
- Any program of the same person can send the thread a message. It begins only while the daemon waits for it, and goes home only if it does not drive.
- While driving, the thread also looks each 0.5 s who is in front, because Windows does not always tell of a program with more rights.
- If the hooks of a hanging thread were taken out, driving is off until that thread is gone (19h3).

**19h3 as built.**
- *A lost hook is repaired, not only noticed.* While driving, the thread looks at each question of the daemon, each 0.5 s, when Windows had the last input of any kind (`GetLastInputInfo`; this also counts what a hook keeps). If at the last question something had come in, and until now no hook has told of it, a hook is lost: new ones go in, then the old ones out. So it takes 0.5 to about 1 s. At each question the pointer goes back to the middle, and its tiny window under it.
- *Never without a sign.* At first new hooks went in at each question. But other programs do that, too, and if two do it at once, events get past both: 2 to 24 of 2000 were lost over there or landed here (seen in the review, both systems). *Test:* another program puts in new hooks each 20 ms to 1 s, 2000 events each time, and none is lost. A finger on the screen is a false sign and costs one change.
- *What the sign does not see:* a lost hook of the keyboard while the mouse moves without a pause, and the other way round. As soon as one of them rests, it is seen.
- *Why not raw input, as planned.* Raw keys would make our own hook deaf as soon as a window of ours is in front (R10), and whether real keyboards with Num Lock, Print Screen, Pause or AltGr send records past a hook nobody could test here. A false alarm would throw the pointer home while somebody types. A wrong sign costs nothing here. *What it costs:* what is typed or moved until then, mostly about 1 s, lands here.
- *Our own menu.* Without raw keys our own window in front does no harm, so the question is "is the menu open?" after all. When it closes, Windows sometimes leaves the front with the hidden window of the daemon (seen in CI), and by the rule of the program in front nothing would have crossed until somebody clicked.
- *Fingers and pens* while the pointer is away: Windows makes steps and clicks out of them, with a mark. They are kept and told to nobody. *A mouse that tells places* and moves while the pointer is away ends driving. One or two jumps can get over before, because the hook cannot tell it from others.
- *Scroll Lock:* the status says "locked" as soon as the light is on.
- *Sleep:* the news that the computer goes to sleep ends driving. After waking all connections are made anew, as before.
- *Words.* `lastEnd` says `raised_home`, `locked_home`, `remote_home`, `asleep_home` or `places_home` (a mouse that tells places) when the reason is on this computer. `raised` and the others still mean the other one. If the hooks of a hanging thread had to be taken out, `captureWhy` is `mouse_hung`, and the app says that it tries again.
- *After a thread that hung,* Weave looks every two seconds whether it is gone, also with the app closed, and starts another one then. Until then other settings do not open the capture either, and the status keeps saying `mouse_hung`.

**Keys held while crossing.** Ctrl is pressed at home, the pointer crosses, Ctrl is released: a hook that keeps this release leaves Ctrl pressed at home until somebody presses it again (R10). So
19h1 takes the states that 19h0 has made common, with "leaving" of [04c](04c-kvm-macos.md): at the crossing it reads which keys are held; the release of a key from home is passed on at home, too;
after coming home the releases of what was pressed while driving are still kept, until nothing is held or for 3 s. With a mouse button held nothing crosses.

**While driving:** both hooks keep all input. The pointer goes to the middle of its screen, as on a Mac. A step is "where it would be" minus "where it is" (R1), so it feels
like this mouse. Windows has no call to hide the pointer everywhere, and changing the pointers of the system would outlive a crash. Instead a window of 3 by 3
pixels, nearly transparent, stands under it and shows no pointer: it is gone, the program in front stays in front (R4), and if we die the window dies, too.

| What goes wrong | What happens | Seen |
|---|---|---|
| The daemon is killed | mouse and keyboard are free after 1 to 3 ms | R1, both systems |
| The daemon hangs, its input thread lives | that thread takes everything back after 1.5 s: it owns hooks and window | both systems, 1.5 to 1.6 s with a moving mouse (19h2) |
| The input thread hangs | Windows holds **each** step for 330 ms: the mouse can hardly be used. So while driving the daemon asks that thread for a sign of life each 0.5 s. After three questions without an answer the thread of the daemon takes the hooks out, and all is free at once. Windows allows that also while their own thread hangs in one (12 of 12 times, R23). Being connected, clipboard and files go on. Only if Windows refuses, the process ends itself, with a line in the log before. Questions are counted, not time, so waking up from sleep is no alarm | R9, R23, both systems: a step took 300 ms, and after 2 s the mouse was free (19h2) |
| Windows throws out the hook of the mouse, or that of the keyboard | nobody is told. Within about a second, or as soon as the other of the two rests, new ones are in, and the pointer is in the middle again (19h3 as built) | CI takes each of them out alone and both together, x64 and ARM. We did not see Windows do it in 28 late answers |
| The menu of our icon is open | nothing crosses until it is closed. The app is another program and does no harm | CI, x64 and ARM (19h3) |
| A program with more rights comes to the front | the hook is blind, so typing would go to the wrong place. Look before crossing, and at each change: come home. The news comes, also from there; raw input would not tell | R4, R9, R10 |
| Lock, another desktop | `EVENT_SYSTEM_DESKTOPSWITCH`, for the lock also the news of the session: come home, let go of all keys that are down on the other computer. Both came at once | R9 |
| "Do you want to allow", other user | the same, and see part 11 | not tried, by hand |
| Sleep | come home before it | the news is made by the test (19h3); a real sleep by hand |
| Another resolution while the pointer is away | the pointer goes to the new middle within 0.5 s, and driving goes on | CI, x64 and ARM (19h3) |

- The callback only takes one lock, decides in `windows_core.rs` and wakes the daemon. No log, no disk, no call into the shell.
- On layouts with AltGr, Windows adds a left Ctrl that nobody pressed. It must not reach the other computer (R23). For the same reason no key combination of ours is Ctrl, Alt and one more key: the emergency keys have Super, too.
- While the pointer is away, the wheel scrolls nothing here. The daemon does not raise its own priority.
- By hand: a real Korean, Japanese and German keyboard (AltGr, arrows with Num Lock, Print Screen, Pause), a real fast mouse, a touchpad, a finger and a pen. Injected input begins behind the driver.
- GitHub's ARM machines open a console each 90 s that asks to update WSL (four of four times the same process, seen without Weave). It took the keyboard from the tests. `windows-tests.ps1` stops that.
- By hand: the start menu is open, or has just been closed, and the pointer crosses. On GitHub's ARM machines nothing crossed while it was in front of a service with fewer rights. There the menu has more rights than usual, probably; an ordinary computer has to show it.
  *Known limit (19h3):* if something like this keeps the pointer here, the app gives no reason. Windows then tells Weave nothing of the mouse, so Weave does not know that somebody pushed. And whoever opens the app to look has it in front by then.
  *Known limit (19h3):* a screen of Windows itself over the whole desktop, such as the start menu on ARM, shows the pointer in the middle while it is away. It lies above our tiny window. Only the look is wrong.
- By hand, besides the table: "Do you want to allow" is answered with this computer's mouse, and then the pointer crosses again; an old black console in front, with capitals; a film that fills the screen, and the bar at the bottom does not
  come up; one screen at 100 and one at 200 percent; sleep 20 times, and then mouse, keys and clipboard work; `powercfg /requests` does not name Weave.
- 19h3, in CI: after 50 crossings as many handles, pictures and windows as before. 1000 were tried once on both systems: 194 handles before, 190 after, and 199 and 192.
- A mouse that reports places instead of steps (tablets, virtual machines, remote desktop) does not cross, as on X11.
- All of this was seen with injected input. 0.2.0 came out before anybody had repeated it with a real mouse and keyboard, by hand.

### 7. Several screens with different scale

All three programs say in their manifest that they know each screen's scale. Then every number is a real pixel, in all calls. The outer edges come from
`EnumDisplayMonitors`, and the walk over screens with gaps is the one we have. GitHub's machines have one screen, so this is tested with made-up lists and by hand.

### 8. Clipboard

- **No polling.** Windows tells of each change. But one copy from PowerShell gave **three** messages (R1): the number of the clipboard is compared and the content read once.
- **A second look at each crossing.** *Noticed otherwise:* something was copied, and the other computer pastes the one before. People of other programs report that the news sometimes does not come. *How:* when the pointer
  comes or goes, [`GetClipboardSequenceNumber`](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getclipboardsequencenumber) is compared once more. It does not open the clipboard, so it costs nothing. 19e builds it and uses it when this
  computer is driven; 19h2 uses it when this computer drives.
- **Reading can wait for the program that copied,** and that one may hang. So it has a thread of its own, see part 4. If another program holds the clipboard open, we try
  for about 10 s. A copy that could not be read is lost, never the listening.
- **Our own content** is known by the owner (`GetClipboardOwner` is our window) and is not read. It needs no mark. What a clipboard program saves again is caught by the comparison that all systems have.
- **Text:** `\r\n` there, `\n` on the wire, and the comparison against echoes uses the second form.
- **Pictures:** the format `PNG` if it is there, else the bitmap that Windows always offers, made into PNG with the crate `png`. When we write: `PNG`, and a bitmap only when
  a program asks for it. Before the daemon ends, Windows asks for what is still missing (`WM_RENDERALLFORMATS`). We answer it, else the bitmap is gone with the daemon. Written in safe Rust, because the picture comes from another device. The limit for the size of the file stays; one for pixels is new.
- **Secrets:** with `ExcludeClipboardContentFromMonitorProcessing`, or a zero in `CanIncludeInClipboardHistory` or `CanUploadToCloudClipboard`, the content counts as secret. It is sent only if somebody has turned that on, as on the other
  systems. The marks can be read (R1). Also the older `Clipboard Viewer Ignore`, which some password managers set.
- **What we write is marked "not to the cloud",** so that Windows does not send text of another device to Microsoft. The history on this computer stays the user's choice.

### 9. Files

- **Names.** `clean_name` already replaces what Windows forbids. New, on Windows: `CON`, `PRN`, `AUX`, `NUL`, `COM1` to `9`, `LPT1` to `9`, and `COM` and `LPT` with a raised `¹`, `²` or `³`, also with an ending, get a `_` in front. This is
  no detail: writing a file `NUL` **reports success and keeps nothing** (R2).
- **Endings that the Explorer never shows** get `.download` behind them: `invoice.pdf.lnk` would look like a PDF, and some are read as soon as the folder is
  shown, which can lead to another computer. They are `.lnk`, `.url`, `.pif`, `.scf`, `.website`, `.appref-ms`, `.library-ms`, `.search-ms`, `.searchConnector-ms`,
  `.accountpicture-ms`, `.desklink`, `.mapimail`, `.mydocs`, `.ZFSendToTarget`: all that have `NeverShowExt` in the registry of Windows Server 2025 and Windows 11 (read there;
  Microsoft does not describe that value). Also `.{...}`, which [the Explorer hides, too](https://learn.microsoft.com/en-us/windows/win32/shell/nse-junction), and `.local`, which changes where
  a program finds its libraries. **Known limit:** other programs can add more that are never shown, such as Office (`.mam`, `.xnk` and others). `desktop.ini` gets a `_` in front.
- **The same names inside a received folder (19f2).** `.local` **stays as it is**: it only changes something for a program in the same folder, and there all is from the same device. `.env.local` or a folder `.local` belong to many
  projects. In Downloads, among the programs of others, a single file still gets the ending. `desktop.ini` **keeps its `_`**, in a folder, too: Windows reads it only in a folder with a special attribute, which we never set, so without
  the `_` it would do nothing either, but could do something later. All other endings as for single files. Names that differ only in capitals, or are the same after cleaning, get a number.
- **Long paths** work without any setting: 537 characters (R2), because Rust writes them in the long form.
- **Mark of the web.** Every received file gets `Zone.Identifier` with zone 3, as it gets the quarantine mark on a Mac. It survives the rename at the end (R2). Office then opens it
  protected, and programs are checked. Disks without such marks (FAT) go without, with a line in the log.
- **No way out of the folder.** Each folder on the way is opened, never through a link, and held so that nobody can rename or delete it until the work is done. **That alone does not hold** (R14): a folder that is held **and empty** can be turned into a
  junction where it stands, by everybody who may write into it, and a file that was then made by its path landed outside. So everything is opened, made and deleted through the open folder, as on Unix, with `NtCreateFile` and
  [`OBJ_DONT_REPARSE`](https://learn.microsoft.com/en-us/windows/win32/api/ntdef/ns-ntdef-_object_attributes): Windows refuses each link itself. No path is used on the way. Tests try the swap while sending and while receiving.
- **The hidden folder** of a transfer is held in the same way. That is also how the clean-up of old ones knows that somebody fills it: locks do not work on folders here. It gets the rights of the folder around it, and not only those of this user as
  on Unix: somebody who may write into the folder for received files can also put something into one that is arriving. Nothing gets out by that.
- **Links in a folder that is sent** (symbolic links, junctions, everything that [stands for something else](https://learn.microsoft.com/en-us/windows/win32/fileio/reparse-point-tags), sockets) are left out and counted, as on Linux: "3 items were not sent". So
  are names that are no proper text.
- **Files of a cloud drive that are not on this computer** (OneDrive and others) are reparse points, too, but do not stand for something else, and their tag says so. They are sent: reading
  [brings them here](https://learn.microsoft.com/en-us/windows/win32/cfapi/build-a-cloud-file-sync-engine), as copying them does. They have to be read in whole blocks of 4096 bytes, and never into memory that begins at an odd address (R17; tried on x64). We read into whole blocks of our buffer, so it never does. Otherwise Windows failed in up to 95 of 100 reads (error 327, 23 or 1, R16 and R17), and a second try worked. The names between the files of a folder make both uneven, so the content is read at the next block and then moved. Counting the folder downloads nothing. If the program of the drive does not run or has no network, the transfer ends and names the
  file. Tried with a small cloud drive of our own in the test, **not with OneDrive itself**. **Known limit:** if one needs longer than 30 s for its next piece, the receiver gives up.
- **Something else holds a new file,** such as a virus scanner: the last rename and each deletion are tried for up to 5 s. "Cancel" works meanwhile, but while a file has to be deleted that somebody holds, the transfer ends up to 5 s later. What cannot be deleted stays hidden, and goes with the clean-up after a day. Some disks (FAT32, exFAT, shared
  ones) delete a file only when everybody has closed it: that is waited for, too. **The clean-up** goes 32 folders deep, as deep as we make them. What is deeper is not from us: it stays, and is not looked at again.
- **Known limit when sending:** a program on this computer can ask Windows to tell it before somebody else opens a file (an "oplock"). Then opening that file waits until the program lets go, and with it one thread of ours.
- **A stop after the end of the folder.** The sender closes with a reset, and the receiver looks for it before the last rename. Windows tells of a reset only to somebody who reads, and never after the other side has closed the connection
  properly (R15). So a sender now ends a folder with the end of TLS only, on every system. **Known limit:** an older Weave still closes; if it stops a folder in that last moment, a Windows computer can keep it.
- **Long paths** in a folder work (over 800 characters tested), at most 32 767. The Explorer itself has trouble with some over 260, and says so when one is opened.
- **Files and a short break (19f3).** After each sleep all links are closed, also after one second (part 11). *Noticed before 19f3, on every system:* somebody sends ten files, the laptop sleeps for a moment; the file on its way
  often arrives, because it has a connection of its own that nobody closes. But the next one finds no link, and **the rest of the ten fails** with "the device is not connected", although the link is back after about 2 s.
  - *How:* before each next file, the sender (`target` in `send.rs`) and the receiver (`receive` in `mod.rs`) wait up to 8 s for the link of the same device. 8, because the first call comes after about 2 s, and because a
    receiver gives up on a group of files after 10 s (`BATCH_GAP`), also in older versions. "Cancel" works meanwhile. A device that was removed is not waited for. The first file of a group does not wait.
  - *An offer that got lost:* the news of the next file may lie in the old link when the receiving laptop falls asleep. The sender then waited 30 s and blamed a firewall. So if the link was replaced while nobody has fetched the
    file, the sender sends the same packet with the same port once more over the new link, and lets the new address of the device in. The offer stays open: a second one could make a receiver that is
    just connecting report a failure, or give it the next file under the wrong name. The packet that is sent once more says so (`again`), so a phone that gives two files the same number loses none. The receiver ignores it if the last file that it was offered has the same `id` and port, also when that one is here already, because the packet can be late; the next file gets another port, so that an older receiver, which keeps both packets, cannot fetch it under this name; without the `id`, two files of the same name and size from two folders would look like one. Older receivers may
    still show a failure in this rare case, although the file is there.
  - *Phones:* they wait only 1 s for the next file, says our own code. The rest arrives there as a second group. Better than today, when it does not arrive.
  - *Not in it:* going on in the middle of a file. If the connection of the file itself dies, that file fails, and nothing half stays behind. Since [plan 22](22-files-arrive.md) it begins again between two Weaves, also after more than 8 s.
  - *Test:* three files, `end_links` during the first one; all three arrive, once each. The link goes after the offer of the second and before it is fetched: the same, once with the news lost and once with a receiver that was just connecting, and nobody reports an error. Two files with the same name and size from two folders, and a slow disk at the receiver: both arrive. The device stays away: after 8 s the message of today. *By hand:* ten large files, close the lid for a moment, and for two minutes.
- Sending: the button and dropping on the window. An entry in Explorer's menu is under "Later".

### 10. The window, icon and pop-ups

- **Slint draws the same window** with the software renderer: tried on GitHub's machine, looks as on Linux (R6). All three programs share the design; only words change ("beside the clock").
- Daemon and window are marked as window programs, else a black console opens beside them (seen in R2). The command stays a console program. Without a console the daemon writes its
  log to `%LOCALAPPDATA%\deskweave\deskweaved.log`, new at each start (the one before is kept) and again from the top after 4 MB.
- **Pop-ups** through the icon (`NIF_INFO`): Windows accepted one in 19 ms (R6), without another library. At most 63 and 255 characters, and no buttons. Pop-ups with buttons need an
  entry in the start menu with an ID and a large library: "Later". With the icon off there are none. They say who goes and comes back (18c), and how it went with files (21d). Those of
  a phone come later, over the same way.
- **What the window does for the icon (19c2):** when the daemon says `front`, it calls `SetForegroundWindow`; the daemon has allowed that at the click. It has a sentence for
  `login_blocked` (`startAtLogin` was refused because it is turned off in Windows), and calls the place "beside the clock". `iconShown: false` means here that
  the panel does not answer. Closing the window needs nothing: the icon belongs to the daemon.

### 11. Sleep, end, login

- Before sleep: come home, let go of all keys that we pressed. New laptops sleep in another way ("Modern Standby"). There ordinary programs may never hear of it, and what people report
  about it does not agree. So three things: we ask for the news (`PowerRegisterSuspendResumeNotification`, which needs no window, so it also comes without the icon); the lock, which mostly comes with sleep, brings the mouse home, too; and
  if both fail, the other computer lets go of all keys after 2 s without a word from us (04b). By hand, on such a laptop. After sleep each link is
  closed, because it only looks alive, and then we announce again. Each device that was connected is also called alone, up to three times in about 75 s, until it is back (02e). This also cuts healthy links after a sleep of one second; they are back in about 2 s. If the news does not come, a dead link ends by itself, only later.
- **What this does to a file on its way:** the one that is running goes on if its own connection has survived; the ones behind it fail. 19f3 repairs that, see part 9.
- **What this does to the pointer:** the code that all systems share handles it, nothing is missing. If a link ends, the driving computer has its pointer back, and the driven one lets go of what was pressed. Nobody is driven again by
  itself after waking. 19g2 and 19h2 have a test each with `end_links` during a session.
- End of the session and the installer: the hidden window of the icon hears it and the daemon ends as with `stop`, in at most 2 s. With the icon off there is no such window: Windows ends the daemon, and the others notice that by the link.
- **Login:** one value in `HKCU\…\CurrentVersion\Run`. It stands in Settings, Apps, Startup. If somebody turns it off there, Windows notes that in `Explorer\StartupApproved\Run`. Microsoft does not describe
  this place, so we only read it: then the switch in Weave is off, and turning it on says where to do it. We never write there. The uninstaller deletes the value (R8).
- **The installer and an open window:** it runs `deskweave stop`, then asks the window to close with `taskkill`, which belongs to Windows, only for this user and without force. The
  window was gone after 39 ms, everything after 1.5 s (R11). With the daemon running, `try-windows.ps1` tries it (19i).
- **19i, also in the test:** installing over an older version keeps settings, keys and paired devices, and the old and the new version still talk to each other. **Also on the page:** a network that Windows calls "public" blocks us; other firewalls; with a
  VPN, enter the address; on a computer of an employer, ask first, as a protection program may raise an alarm; the rule of the firewall stays after removing; two programs of this kind at once fight for the mouse. **No release waits for a signature.**

## Features and budgets

| Feature | On Windows |
|---|---|
| `mdns`, `clipboard` (with images), `files`, `kvm`, `icon` | yes |
| `notifications` (of a phone) | list in the app, no pop-ups yet |
| `drag` | receiving from a Mac: with 19g2. From Windows: 19j |
| `kvm-portal` | does nothing, as on a Mac |

A build without a feature has none of its code, calls or crates. The switches, the choice for each device and the policy work as they are.

**Measured, release build:** the size of the program, the memory that belongs to it alone ("private") after 10 s, and processor time in 30 s.
The table is from the time of each part. The sizes and limits of today stand in `scripts/budget.ps1` and `scripts/windows-installer.ps1`: on 30 December 2026
the daemon had 2.68 MB (limit 2.70), the command 0.33 (0.33), the app 5.35 (5.43) and the installer 3.39 (3.50).

| | Measured | First limit |
|---|---|---|
| Daemon without features | 2.03 MB (R6) | 2.4 MB |
| with `mdns` | 2.15 MB; ready in 28 to 59 ms; private 1.2 MB, 7.3 MB with shared pages; 1 thread; 0 ms (R5) | private 2 MB, 10 MB with shared pages, 35 ms: Windows counts in steps of 15.6 ms, so this is two of them |
| the core as it is built (19a), with `mdns`, `notifications`, `icon` | 1.97 MB; private 1.4 to 1.5 MB, 8.1 to 8.6 MB with shared pages after a minute; 0 ms | |
| with all but `files`, without the Windows sides | 2.40 MB (R6) | |
| the same with half of the C runtime inside (19c1) | 2.02 MB, 21 KB more | 2.10 MB until 19f1 |
| and with `files` for single files (19f1) | 2.18 MB, 163 KB more; private 1.4 MB, 8 MB with shared pages; 0 ms | 2.20 MB until the icon: the measured size, rounded up to the next 32 KiB |
| a daemon that may receive files (19f1) | private 2.0 to 2.5 MB, 10.7 to 13.6 MB with shared pages; 0 ms; the higher values on ARM | private 2,304 KiB, 12,928 KiB with shared pages: the highest of the measurements on x64, where CI looks (2,064 and 11,700 KiB), plus 10 percent, rounded up to the next 128 KiB. Only shell32 knows where Downloads is, and it takes this memory. A daemon with files off does not load it and keeps its 2 MB. The registry would be lighter, but [Microsoft advises against it](https://devblogs.microsoft.com/oldnewthing/20031103-00/?p=41973), and the icon loads shell32 anyway |
| with the icon, too (19d, measured without `files`) | 2.08 MB; private 2.1 to 2.2 MB, 12.3 MB with shared pages; 0 ms; with the icon off private 1.4 MB, 7.9 MB with shared pages. On ARM: 1.85 MB; private 2.6 MB, 11.5 to 14.7 MB with shared pages; off 1.6 MB and 9.2 to 9.8 MB | 2.29 MB with files, start at login and waking from sleep: these add 84 KB (2,101,248 bytes instead of 2,017,280), rounded up to the next 32 KiB; private 2.4 MB, 13 MB; with the icon off as before |
| with being driven (19g1) | 2.42 MB: 164 KB more; memory as before. While a device may drive it (tried in a program of our own, because the switch is not there yet; icon off): private 1.6 MB instead of 1.4, 9.4 MB with shared pages instead of 8.3; 0 ms | 2.46 MB: the measured size, rounded up to the next 32 KiB, and one such step more |
| and with folders (19f2), with everything above | 2.68 MB: 26 KB more (2,680,320 bytes instead of 2,654,720); memory as before | as before, 2,719,744 bytes |
| and with driving others (19h2), with everything above | 2.73 MB: 23 KB more (2,731,520 bytes instead of 2,708,992; short lists instead of trees for the held keys save 9 KB), 2,739,712 with version 0.1.2; memory as before | 2,752,512 bytes: the measured size, rounded up to the next 32 KiB |
| and with "always home" (19h3), with everything above | 2.73 MB: 2,729,984 bytes, after 2,739,712 with 19h2. With #147 and #148 it had been 2,754,048, over the limit; then certificates were read with what rustls has anyway, 24 KB less. Allowed to control a device that is away: 1.8 MB of its own, 9.5 MB in all, 0 ms in 30 s | the same; its memory: 2 MB and 10.4 MB, as for being controlled |
| Everything | 2.7 to 3.0 MB, a guess | 3.5 MB |
| Command | 0.30 MB, without `files` (R6); 0.32 MB with half of the C runtime inside (19c1) | 0.33 MB for now, 0.6 MB in the end |
| Window, with its service (19c2) | 5.94 MB; private 6.9 MB, 25 MB with shared pages; 0 or 16 ms at rest | 6.3 MB; private 8 MB, 28 MB; 35 ms |
| Window, from the start until it stands there | 27 to 73 ms, six starts, until Windows knows the window (R7); 57 and 74 ms with the start of the service (19c2) | 500 ms |
| Installer | 3.57 MB with everything up to 19g3 (R22); 9.1 MB on the disk | 4 MB |

**Why the icon has limits of its own:** Windows loads user32, gdi32, shell32, windows.storage and combase for it, 0.7 MB private and 4.4 MB in all. The daemon links to them
with `/DELAYLOAD`, so they come at the first use, and with the icon off they never come. If it is turned off while the daemon runs, they stay until the next start. The flag that keeps
libraries to Windows' own folder (`/DEPENDENTLOADFLAG`, 19c1) counts only for the others, so each program first tells Windows the same with `SetDefaultDllDirectories`. The thread of the icon
then loads these libraries and looks for the newest functions in them. A call into one that is missing would end the daemon; so it says "no icon in the panel" and goes on without.
`budget.ps1` lays wrong libraries beside the program and looks which ones were loaded, in both cases. The limit of 2432 KiB is a tenth above the largest run (2220). To open the window the daemon calls `CreateProcessW` itself: Rust's `Command`
would add 55 KB. The path is quoted and also given on its own, and no handle is passed on.

For comparison: an empty program with tokio, rustls and both hooks has 1.03 MB and 1.3 MB private memory (R1).

**Installer: NSIS**, free under the zlib licence. The same three programs, both without an administrator:

| | NSIS 3.13 (R7) | Inno Setup (R6) |
|---|---|---|
| Download | 2.98 MB | 4.91 MB |
| Its own uninstaller on the disk | 38 KB | 4.45 MB, more than our daemon |
| Installs in | 0.7 s | 3.1 s |

Both removed everything they had installed. NSIS is not on GitHub's machine, so CI gets one fixed version and compares its SHA-256.

**19i as built.** `scripts/windows-installer.ps1` makes `deskweave-windows-x86_64.exe` from the three programs and the licences, `packaging/windows.nsi` says what it does.

- **Nothing is half there.** All new files are written beside the old ones, into `deskweave-new`. Then the programs are asked to end: `deskweave stop`, and `taskkill` without force for the
  app. After 10 s it says what to do, with Retry and Cancel, and after Cancel the old app opens again. Only then the files change places, by a new name on the same disk, and the old ones go. If one step fails, all go back. It
  asks for twice the room before it writes, and starts only once at a time. What a cut in between leaves behind, the next start puts right.
- **Where:** `%LOCALAPPDATA%\Programs`, always. It ignores `/D=`, because files are deleted there. Run "as administrator" it stops: it would install for that person, and our programs refuse to run that way.
- **Removing** takes the programs, the entries and the start at login. Settings, key and paired devices stay, unless the box is ticked. Links in there are not followed: `RMDir /r` of NSIS does
  follow them, so it is not used at all (R18). A quiet removal (`/S`) that fails still ends with 0: the uninstaller goes on in a copy of itself, and NSIS does not wait for it.
- **The installer itself is a 32-bit program,** because NSIS has no other. What it installs has 64 bits.
- **Light, dark and high contrast.** In dark the buttons stay light: Windows has no documented way to dark ones. The picture is there in five sizes, for 100 to 200 percent.
- **Going back** to an older version is possible; it says which version takes the place of which.
- `try-windows.ps1` does all of it in a profile of its own, whose name has spaces, "ë" and "中文", on a small disk that it can fill. It goes through: quiet; both pages in three looks; started twice; cancelled; an old and
  a new version that talk to each other before and after the update; a file that is held, an old one and a new one; a service that hangs; cut off; a full disk; removed while it runs; with clicks.

## Tests

**What GitHub's machines can do** (`windows-2025`, and `windows-11-arm`): there is a real desktop, 1024 by 768, one screen, with mouse, shell and clipboard. Hooks see `SendInput`, raw
input too, the pointer moves, windows can be photographed (R1, R3, R6). There is no Windows 11 machine with an Intel processor. The user there is an administrator **without** the question for
permission, so everything runs with high rights; a program with a lower label shows the difference (R4).

| In CI | By hand, on a real computer |
|---|---|
| names, keys, core of the capture (also on Linux) | the warnings at the first start, the firewall, Smart App Control |
| pipe: another user, a second daemon, a stolen name | real mouse, touchpad, fast mouse; does it feel right |
| clipboard: text, picture, marks of secrets, a program that hangs, news that does not come | screens with different scale, plugged in and out |
| files: forbidden names, swap of a folder, mark of the web, full disk | lock, "Do you want to allow", sleep, change of user, remote desktop |
| driven: each pixel, keys, wheel, swapped buttons, Shift of a hand here stays down, a refused step, a hand here takes over, the reason in `return` | after a real login: the icon is there once, the window stays closed; the icon at 100 to 200 percent; sleep 20 times, short and long, and all is connected again; log out, restart and shut down without being held up |
| driving: cross, old steps stay here, 20 times home with a moving mouse, killed, hanging daemon, hanging thread, administrator in front, another desktop, a box around the pointer, keys and buttons held on both sides, Scroll Lock, a key that must be held to cross, too many messages for the thread, a message of another program, in turn with being driven also with a key held; each hook gone, another program that puts in new hooks all the time, our menu, another resolution, fingers, a mouse that tells places, 50 crossings and their handles (19h3) | AltGr and other layouts, arrows with Num Lock, Print Screen, Pause, a password manager, Office and Paint for pictures |
| icon: menu, clicks, Explorer killed, a thread that hangs or ends, end of the session, no icon left after quitting; the news after sleep; a pop-up, once "do not disturb" is off (seen in 19d2) | "Turn off" in the Task Manager and what the window says then |
| installer: all that `try-windows.ps1` does, see "19i as built" | Windows 10; the pages at 200 percent |
| a refused port 1716; several files over a short break (all systems) | a computer without a mouse; the light of Caps Lock |

By hand only with a double click, and with a list of few steps for each part.

| Job | Runs for | Minutes |
|---|---|---|
| `windows`: clippy, build, limits | everything that can change the daemon | 4 without stored builds, 2 with (measured in 19b) |
| `windows-tests` | the same, and tests | 4 without stored builds, 3 with, at the same time as `windows` |
| `windows-app` | the window, 19c on; the installer and its try, 19i on | 20 without stored builds, 7 with (measured in 19c2), and 2 for the installer (R22) |

On 29 and 30 December 2026 the three took 11 to 13, 16 to 18 and 12 to 25 minutes.

- **Stored builds:** GitHub keeps 10 GB for a repository and then throws out the oldest. 8.9 were used on 30 December 2026. Stored, from `main` only: Rust itself, and the
  libraries for `windows`, `windows-tests` and `windows-app`. Not stored: anything of `windows-11-arm`, installers, NSIS, our own crates. 19b measured 691 MB: Rust itself 278,
  `windows` 213, `windows-tests` 200. 19c2 measured 894 MB for `windows-app`. If all this gets near 10 GB, that one goes first.
- The stored builds do not notice a changed `[profile]`: `rust-cache` reads the `Cargo.toml` of each crate, and ours has the profiles in the one above them. So all jobs put
  `hashFiles('Cargo.toml')` into its `key`.

- `ci_plan.py`: a file `windows*.rs` or `*.nsi` starts only these jobs. A file for X11, Wayland or the Mac does not start them. `windows` itself checks the builds with no feature and with all, so that
  `features` gets no slower.
- Pull requests use `windows-2025`. `windows-11-arm` runs the tests only in the full run that somebody starts by hand, as Apple silicon does. Windows machines did not make us wait in any of the runs, unlike Macs.
- `release.yml` has the jobs `windows` and `windows-try`, and `WINDOWS` in `scripts/release.py` turns them on. Then the draft has one file more, with its sum and its statement of origin. The
  self-test of `release.py` tries both, and says which pages have to change with the switch.

## Risks, and what we do not know

| | |
|---|---|
| **Virus scanners** may dislike a new, unsigned program that has a keyboard hook and starts at login | hooks only while driving helps. If one reports it: tell the maker, and say it on the page. Signing helps most |
| **SignPath may say no** | then it stays unsigned, or the Store |
| Games and full screen | some read the mouse in their own way or hold it. Scroll Lock keeps the pointer here. Injected places instead of steps may not turn the view in a game |
| Windows sets port 1716 aside | only reports about blocks of ports. 19a3 makes it harmless for UDP |
| How Windows names network adapters | `vEthernet (WSL (Hyper-V firewall))` and `vEthernet (nat)` were found, and `netif.rs` leaves both out. Other programs have names of their own |
| Port 5353 beside Windows' own mDNS | works: Windows heard a Linux computer in each of 17 rounds (19a). But mDNS is sent through one adapter only, the one that Windows picks, by the same code as on Linux and Mac. A computer behind another adapter is found by the broadcasts, which go to all |
| Dragging from Windows | the plan: our own window at the edge is asked by Windows what is dragged, only then. Whether the drag then ends without dropping has to be tried |
| The real mouse skips what was tried here | all tries used injected input, as on the Mac |
| The window can open partly outside a small screen (R6) | 19c2 opens it inside, and makes it smaller when the scale has changed |

## Later

Signing (waits for the owner); the Store (needs an MSIX, which also gives updates); pop-ups with buttons; "Send with Weave" in Explorer; dragging (19j); ARM (the small tries of R1 ran there unchanged); touchpad
gestures; "stay here while a program fills the screen" and "lock all computers with Win+L", both as a choice; saying for sure that the firewall blocks us; `winget`; automatic updates (20).

## Tried

All on 2026-12-23, branch `try/windows` of a fork. System: Windows Server 2025, build 26100. R1, R9 and R10 also on Windows 11, build 26200, ARM, with the same answers, except that
there the start menu lay over the windows of R9 and R10, so "more rights" and "our own window" were seen on the server only.

| | Run | What |
|---|---|---|
| R1 | 51435471439 | desktop, hooks, late and killed hooks, clipboard, smallest program. Its last step, another user at the pipe, failed by a mistake in the try |
| R2 | 51436133208 | our crates, feature by feature; pipe and another user; names, marks, long paths; the window with made-up devices |
| R3 | 51436662702 | raw input, the edge of the screen. Hiding the pointer and the administrator failed by mistakes in the try |
| R4 | 51437243904 | both again: the pointer is hidden, and a program with ordinary rights in front of one with high rights |
| R5 | 51437378648 | the core of the daemon runs, three starts. Red at the end only because the try used a command that does not exist |
| R6 | 51438579518 | sizes, icon, window without a console, installer made with Inno Setup. Its times for the window are wrong, see R7 |
| R7 | 51440969389 | start of the window, installer made with NSIS |
| R8 | 51445431281 | removing while the window is open; login value. The other two jobs did not build, a mistake in the try |
| R9 | 51445736486 | our mark in raw input, a lost keyboard hook, a hanging input thread, news of the program in front, of the desktop and of the lock |
| R10 | 51446225564 | the same with three programs: our own window, an ordinary one, one with more rights; Ctrl held while crossing |
| R11 | 51447308708 | removing once more, each step timed |
| R12 | 51591548202, 51592071001, 51592343645, 51594634485, 51596215103 | injected input: the table in part 5. The answers are of the server; on ARM the start menu lay over the window again, and the places of the keys and pixels were the same |
| R13 | 51631106434 | a key that is held while a program with more rights is in front, what tells of that program, of the lock and of a hand here. On ARM the start menu lay over all, so only the lock was seen there |

For 19f2, on 2026-12-24, on Windows Server 2025 and on Windows 11, ARM, with the same answers:

| | Run | What |
|---|---|---|
| R14 | 51621182856 | folders that are held, swapped and turned into junctions; links; files of a cloud drive of our own, with its program and without; a shared disk |
| R15 | 51621474613 | how Windows tells of a reset |
| R16 | 51625688437 | reading files of a cloud drive in pieces of different size: 25 files each time, eight ways |
| R17 | 51642378488 | the same with an even and an uneven place in memory: 150 files each time, eight ways, on ARM. Afterwards 4,000 files on both without a failure (51645386753) |

For 19i, on 2026-12-25, on the same two:

| | Run | What |
|---|---|---|
| R18 | 51713258804 | the installer, from 0.1.1 to the version of that day, all steps of `try-windows.ps1`. Also good on ARM, where the x64 programs and the installer run unchanged |
| R19 | 51713311742 | the job `windows-app` and the two jobs of `release.yml`, as they are |
| R20 | 51712748346 | the pages at 100, 125, 150 and 175 percent. The screen there was too small for 200 |
| R21 | 51713285727 | the same as R18, without the question for free space, so that writing fails in the middle: also then all is as before |
| R22 | 51742917333, 51745296579, 51744745106 | after the review: `windows-app` as it is; the same try on both systems; twelve mistakes planted into the installer and its old way to change places, all noticed. On ARM the look of the pages was not seen: the start menu lay over them |

For 19h2, on 2026-12-25, on the same two:

| | Run | What |
|---|---|---|
| R23 | 51697520555, 51697822092, 51698185489, 51698688344 | what the hooks report: AltGr, the number pad, Korean and Japanese layouts, swapped buttons, the time of a step, steps on their way, another program that injects; taking hooks out while their thread hangs |

**Only read, not tried:** all that Windows shows at the first start, signing, the desktop of "Do you want to allow", change of user, remote desktop, sleep of both kinds, a computer without a mouse, ports that are set aside,
a hook that Windows itself throws out (we took it away ourselves), all of it with a real mouse and keyboard.

## Sources

- Input: [keyboard hook](https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelkeyboardproc), [mouse hook, time limit](https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelmouseproc), [`SendInput`](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendinput), [raw input](https://learn.microsoft.com/en-us/windows/win32/inputdev/about-raw-input), [its header](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-rawinputheader), [events](https://learn.microsoft.com/en-us/windows/win32/winauto/event-constants), [how they arrive](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwineventhook), [is there a mouse, are its buttons swapped](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getsystemmetrics), [is a key down](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getasynckeystate), [state of the locks](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getkeystate)
- Rights: [the question for permission](https://learn.microsoft.com/en-us/windows/security/application-security/application-control/user-account-control/how-it-works), [`uiAccess`](https://learn.microsoft.com/en-us/windows/win32/winauto/uiauto-securityoverview), [pipes](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights), [shared ports](https://learn.microsoft.com/en-us/windows/win32/winsock/using-so-reuseaddr-and-so-exclusiveaddruse), [session news](https://learn.microsoft.com/en-us/windows/win32/termserv/wm-wtssession-change)
- First start: [SmartScreen](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation), [Smart App Control](https://support.microsoft.com/en-us/windows/security/threat-malware-protection/smart-app-control-frequently-asked-questions), [firewall](https://learn.microsoft.com/en-us/windows/security/operating-system-security/network-security/windows-firewall/rules), [ways to publish](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/choose-distribution-path), [Artifact Signing](https://learn.microsoft.com/en-us/azure/artifact-signing/quickstart), [free Store account](https://blogs.windows.com/windowsdeveloper/2025/09/10/free-developer-registration-for-individual-developers-on-microsoft-store/)
- Clipboard and files: [formats and marks](https://learn.microsoft.com/en-us/windows/win32/dataxchg/clipboard-formats), [owner](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setclipboarddata), [news](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-addclipboardformatlistener), [when a format is asked for](https://learn.microsoft.com/en-us/windows/win32/dataxchg/wm-renderformat), [before the owner ends](https://learn.microsoft.com/en-us/windows/win32/dataxchg/wm-renderallformats), [names](https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file), [long paths](https://learn.microsoft.com/en-us/windows/win32/fileio/maximum-file-path-limitation)
- Sleep: [news](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-registersuspendresumenotification), [Modern Standby](https://learn.microsoft.com/en-us/windows-hardware/design/device-experiences/prepare-software-for-modern-standby), [reports that do not agree](https://learn.microsoft.com/en-us/answers/questions/48395/cannot-receive-wm-powerbroadcast-message-on-win10)
- Rest: [`taskkill`](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/taskkill), [stored builds](https://docs.github.com/en/actions/reference/workflows-and-actions/dependency-caching), [icon and pop-ups](https://learn.microsoft.com/en-us/windows/win32/api/shellapi/ns-shellapi-notifyicondataw), [start at login](https://learn.microsoft.com/en-us/windows/win32/setupapi/run-and-runonce-registry-keys), [network changes](https://learn.microsoft.com/en-us/windows/win32/api/netioapi/nf-netioapi-notifyunicastipaddresschange), [Unix sockets in Rust](https://github.com/rust-lang/rust/pull/147335), [GitHub's machines](https://docs.github.com/en/actions/reference/runners/github-hosted-runners)
