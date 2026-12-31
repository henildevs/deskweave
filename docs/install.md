# Installing Weave

Install it on both computers. Then open Weave on both, and it leads you through the rest.

**[The newest release](https://github.com/withweave/weave/releases/latest)** has a file for each system:

| You have | Take |
|---|---|
| Ubuntu 22.04 or newer, Debian 12 or newer, or a system that builds on them, like Linux Mint | [`deskweave-linux-x86_64.deb`](https://github.com/withweave/weave/releases/latest/download/deskweave-linux-x86_64.deb) |
| Fedora, openSUSE Leap 16 or Tumbleweed | [`deskweave-linux-x86_64.rpm`](https://github.com/withweave/weave/releases/latest/download/deskweave-linux-x86_64.rpm) |
| A Mac with macOS 13 or newer, with Intel or Apple silicon | [`deskweave-mac-universal.dmg`](https://github.com/withweave/weave/releases/latest/download/deskweave-mac-universal.dmg) |
| Windows 11, with Intel, AMD or ARM | [`deskweave-windows-x86_64.exe`](https://github.com/withweave/weave/releases/latest/download/deskweave-windows-x86_64.exe) |

There is nothing for Linux on ARM yet. An Android phone needs only the free app
[KDE Connect](https://f-droid.org/packages/org.kde.kdeconnect_tp/).

What nobody has tried by hand yet says so: *(not tried)*. If something is different for you, please
[tell us](https://github.com/withweave/weave/issues).

## Linux

**Install:** double click the file, then "Install", and your password. *(not tried)* Or in a terminal, in the folder with the file:

| System | Install or update | Remove |
|---|---|---|
| Ubuntu, Debian, Mint | `sudo apt install ./deskweave-linux-x86_64.deb` | `sudo apt remove deskweave` |
| Fedora | `sudo dnf install ./deskweave-linux-x86_64.rpm` | `sudo dnf remove deskweave` |
| openSUSE | `sudo zypper install ./deskweave-linux-x86_64.rpm` | `sudo zypper remove deskweave` |

- The packages have no signature of their own, so your system may say that it does not know where they come from.
  openSUSE asks "Abort, retry, ignore?": "i" goes on. [How to check a file yourself](#is-the-file-the-right-one)
- On Ubuntu some programs open a `.deb` as an archive, or do not replace or remove it. Then use the command.

**Start:** "Weave" is in your list of programs. For a start with the computer, turn on "Start by itself, when you log in" in its
settings.

**Update:** close the app, and install the new file over the old one. The part that runs without the app goes on meanwhile, so that
nothing on its way breaks off. When you open Weave again, it says "Another version of Weave still runs." Press "Start again".

**Remove:** first the two steps under [Before you remove it](#before-you-remove-it). Then remove it where you see what is
installed, or with the command above. Weave ends by itself.

**Firewall:** Ubuntu and Fedora Workstation need nothing. Weave uses the ports of KDE Connect: 1716 to 1764, TCP and UDP. *(not tried)*

- openSUSE, or if you use `firewalld`: `sudo firewall-cmd --permanent --add-service=kdeconnect`, then `sudo firewall-cmd --reload`
- If you turned on `ufw`: `sudo ufw allow 1716:1764/tcp`, then `sudo ufw allow 1716:1764/udp`

## Mac

1. Open the file. It shows Weave on the left and Applications on the right. Drag Weave onto Applications.
2. Open Applications, and Weave in it. macOS stops it this one time.

### macOS stops it at the first start

Apple has not checked this app: that needs a paid account at Apple, which this project does not have. So macOS cannot tell you
whether it is good, and Apple writes that opening such an app all the same is
[the most common way for a Mac to get infected](https://support.apple.com/guide/mac-help/mh40616/mac). Do it only if you know
where the file comes from: [check it first](#is-the-file-the-right-one), and do not make it a habit.

**macOS 15, 26 and newer**

1. The message: *"Weave" Not Opened. Apple could not verify "Weave" is free of malware that may harm your Mac or compromise your
   privacy.* Press "Done".
2. Open System Settings, "Privacy & Security", and scroll down to "Security". There stands: *"Weave" was blocked to protect your
   Mac.* Press "Open Anyway" beside it. The button is there for about an hour after the message.
3. The question: *Open "Weave"? Apple is not able to verify that it is free from malware that could harm your Mac or compromise your
   privacy. Don't open this unless you are certain it is from a trustworthy source.* Press "Open Anyway".
4. *You are attempting to open an app that may cause harm to your Mac or compromise your privacy.* This needs the name and password of
   somebody who may administer this Mac. Then press "OK".

![The four steps on macOS 15: the message, the button in the settings, the question, and the password](images/mac-first-start.png)

This was looked up on macOS 15.8 and 26.7, up to the password (on 26 up to step 3).

**macOS 13 and 14** *(not tried)*

1. macOS says that it cannot check the app, or its developer. Close the message.
2. In Finder, open Applications. Hold Control, click Weave, and choose "Open".
3. Press "Open".

After that, Weave opens like every other app, until the next update.

**If the button is not there,** your Mac may belong to an organisation that does not allow this. Then it is their decision: ask
them. We know no other way, and advise against any that turns a protection of your Mac off.

### What macOS asks you to allow

| It asks for | When | Why |
|---|---|---|
| **Local Network** *(not tried)* | on macOS 15 and newer, at the first start | to find your other devices. Without "Allow" it finds nobody. Later: System Settings, "Privacy & Security", "Local Network" |
| **Accessibility** | when you turn on sharing the mouse and keyboard | to move the pointer and to type. Nothing else needs it. System Settings, "Privacy & Security", "Accessibility", turn on Weave |
| **Downloads folder** | when you turn on files | to save the files you receive there. If you chose another folder, macOS may ask for that one |

Is Weave missing in one of these lists? Press "+" there and choose Weave in Applications. Is its switch on, and Weave still says that macOS has to
allow it? Turning it off and on is not enough: take Weave out with "−", then add it with "+".

If the firewall of your Mac is on, it asks about `deskweaved`, the part of Weave that runs without the app: "Allow".

### Updating and removing

**Update:** in Weave, open the settings and press "Quit Weave". Then drag the new one to Applications and choose "Replace". macOS stops
it once more, as at the first start. *(not tried)*

An update should keep the permission "Accessibility". *(not tried by hand)* It does not when you go from 0.3.1 or older to a version after 0.3.1: macOS has
to allow Weave once more, and there is a step before that update. Both are in the [CHANGELOG](../CHANGELOG.md). Who comes from 0.1.0 has to allow it
once more, too.

**From an external disk** Weave works too, but not "When you log in". It goes on when the app is closed, so press "Quit Weave" before
you eject the disk. *(not tried)*

**Remove:** first the two steps below. Then press "Quit Weave" in the settings, and move Weave from Applications to the Trash.

## Windows

1. Open the file. Windows warns the first time: see below.
2. Press "Install". It is only for you and needs no administrator. Weave opens when it is ready. After that it is in the start menu.
3. Windows asks whether Weave may be reached over the network. Allow it for **private** networks. If a page of Weave tells you about that first, press
   "Go on" there.

For a start with the computer, turn on "Start by itself, when you log in" in its settings.

GitHub's machines have tried installing, updating and removing, on Intel, and once on ARM. What Windows itself warns of and asks has not been
seen there. Windows 10 has no tests of its own, as GitHub has no such machine: Weave is used on one computer with 22H2, and parts were tried on
Windows Server 2022.

### Windows warns at the first start

This file has no signature. So Windows does not know who made it, and cannot tell you whether it is good. The warning comes again with each
new version. Go on only if you know where the file comes from: [check it first](#is-the-file-the-right-one).

| What you may see | What it means, and what to do |
|---|---|
| Your browser says that the file is not often downloaded | It says so of files that few people have downloaded. If you have checked it, keep it |
| **"Windows protected your PC"** | Press "More info", then "Run anyway". Microsoft [describes this](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation) |
| **Smart App Control** has blocked it | Weave does not run on this computer. Windows [allows no single app there](https://support.microsoft.com/en-us/windows/security/threat-malware-protection/smart-app-control-frequently-asked-questions), and we advise against turning this protection off |

**If a company or a school manages your computer,** its IT department decides. It may have taken "Run anyway" away, or a protection program may
raise an alarm. Ask there before you install Weave. We know no other way, and look for none.

### The question of the firewall

Allow **private** networks: that is your home. Your other devices can then find this computer, and fetch the files that you send. Leave **public**
networks off: there, in a café or a hotel, strangers are in the same network. The yes needs somebody who may administer this computer.

- **You said no, or nothing is found?** Windows Security, "Firewall & network protection", "Allow an app through firewall": press "Change
  settings", and turn on "Private" beside Weave.
- **Your own network counts as public?** Then Weave is blocked at home, too. Choose "Private network" in Settings, "Network & internet", in the
  properties of your network.
- Another firewall has to let in the ports 1716 to 1764, TCP and UDP.
- With a VPN the other computer may not be found. Then connect by its address.

### What does not work on Windows yet

- Dragging files over the edge **from** Windows. Drop them on the device in the app instead. Files dragged from a Mac, or from Linux with GNOME, do arrive.
- The messages of your phone do not pop up. You see them in the app.
- There is no "Send to" for your devices in the menu of a file.
- Mouse and keyboard do not go over, in either direction, while the computer is locked, while it asks "Do you want to allow", or while a program
  opened as administrator is in front. Windows wants that, and it stays so. The app says why.

### Updating and removing

**Update:** open the new file, and press "Install". Weave closes for a moment and opens again. Your settings and devices stay.

**Remove:** Settings, "Apps", "Installed apps", Weave, "Uninstall". The start at login goes, too. Your settings, the key of this computer and your
devices stay, unless you tick the box there that deletes them. What you answered to the firewall stays as well: you can take Weave out of the
list named above.

**One at a time:** two programs that share a mouse get in each other's way. Quit the other one first.

## Before you remove it

1. In the settings, turn off "When you log in".
2. Forget each device. That also takes it out of the menu of your file manager.

What stays are your settings and the key of this computer. To remove them, too, delete these folders:

- Linux: `.config/deskweave` and `.local/share/deskweave` in your home folder
- Mac: `Library/Application Support/deskweave` in your home folder
- Windows: `AppData\Local\deskweave` in your user folder

## Is the file the right one?

GitHub builds every file of a release from the public source, and nobody's own computer is involved. You can check that. It tells you
where a file comes from, not that the program is good.

**The quick way:** compare its sum with the one in `SHA256SUMS`, which lies beside the files of the release.

- Linux: `sha256sum deskweave-linux-x86_64.deb`
- Mac: `shasum -a 256 deskweave-mac-universal.dmg`
- Windows, in PowerShell: `Get-FileHash deskweave-windows-x86_64.exe`. Large and small letters are the same here.

This finds a damaged download. It does not help against somebody who can change the release itself.

**The thorough way:** GitHub has signed how each file was built. With its program [`gh`](https://cli.github.com), after `gh auth login`, which needs an account
at GitHub. Use the name of your own file, and type all of it in one line:

```sh
gh attestation verify deskweave-windows-x86_64.exe --repo withweave/weave --signer-workflow withweave/weave/.github/workflows/release.yml --source-ref refs/heads/main
```

For a file of 0.3.1 or older, take `--owner henildevs --signer-workflow henildevs/deskweave/.github/workflows/release.yml` instead: the project had
another address then.

It must say that the verification succeeded. Then this file was built by our
[release workflow](https://github.com/withweave/weave/blob/main/.github/workflows/release.yml), from our branch `main`.

## New versions

Weave does not look for new versions, and tells you nothing about them. On the
[page of the project](https://github.com/withweave/weave), "Watch", "Custom", "Releases" lets GitHub write to you.

## Build it yourself

On a Mac with Apple's command line tools: `git clone https://github.com/withweave/weave`, then
`weave/scripts/mac-app.sh`. It builds Weave and puts it into Applications. macOS does not stop what this Mac has built itself.
But each build is another app for macOS: if you share the mouse and keyboard or the screen, allow it again after each one. The script
takes the old permission of Weave away, else the switch in the System Settings could look on and still do nothing.
