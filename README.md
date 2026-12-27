<a href="#get-weave"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/images/readme/weave-dark.svg"><img src="docs/images/readme/weave-light.svg" width="100%" align="top" alt="Weave. All your devices. One desk. For Linux, Mac, Windows and your Android phone. One mouse and keyboard: push the pointer over the edge, and it goes on over there. One clipboard: copy here, paste there. Any file: drop it on a device, whole folders, too. Your phone, too: see its messages here, and answer them here. It stays home: no account, no server, and you allow each thing."></picture></a>

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/images/readme/window-dark.png"><img src="docs/images/readme/window-light.png" width="100%" alt="The app: this computer, a MacBook beside it, and what the MacBook may use"></picture>

One mouse and keyboard, one clipboard, and files for all your computers, plus the messages of your phone.
Screens and sound come later.

## Get Weave

| | Get it | Then |
|---|---|---|
| **Linux** (Intel or AMD, X11 and Wayland) | [.deb](https://github.com/henildevs/deskweave/releases/latest/download/deskweave-linux-x86_64.deb) or [.rpm](https://github.com/henildevs/deskweave/releases/latest/download/deskweave-linux-x86_64.rpm) | [Install it](docs/install.md#linux) |
| **Mac** (macOS 13 or newer, Intel and Apple silicon) | [.dmg](https://github.com/henildevs/deskweave/releases/latest/download/deskweave-mac-universal.dmg) | [Allow the first start](docs/install.md#mac) |
| **Windows** (Windows 11, Intel, AMD and ARM) | [.exe](https://github.com/henildevs/deskweave/releases/latest/download/deskweave-windows-x86_64.exe) | [Allow the first start](docs/install.md#windows) |
| **Android phone** (LineageOS included) | [KDE Connect](https://kdeconnect.kde.org/download.html), a free app | Pair it in Weave |

> [!NOTE]
> Weave is young, and things may still change. If something goes wrong, please [tell us](https://github.com/henildevs/deskweave/issues).

<details><summary><b>For developers</b></summary><br>

- Written in Rust. The command, the packages and this repository are called `deskweave`, because other programs already have a command `weave`.
- How it is built: [architecture](docs/architecture.md), [protocol](docs/protocol.md), [roadmap](docs/plan/00-roadmap.md), and [the wiki](https://github.com/henildevs/deskweave/wiki) with diagrams.
- Every feature can be turned off, also by an administrator: [features](docs/features.md).
- Want to help? People and coding agents read [AGENTS.md](AGENTS.md) first.
- On a Mac, `scripts/mac-app.sh` builds `Weave.app` and puts it into Applications. It gets Rust from [rustup.rs](https://rustup.rs) if it is missing.
- [TwinDesk](https://github.com/InukaAsith/TwinDesk) is the reference for the features. Weave is a new implementation, not a fork: [more](docs/twindesk-reference.md).
- Weave speaks the protocol of [KDE Connect](https://invent.kde.org/network/kdeconnect-kde). Parts of the code for finding and pairing devices are derived from its source.

</details>

<sub>Free software under the [GPL-3.0](LICENSE). Mac, Linux, Android and Windows are trademarks of their owners. Weave is not connected to them.</sub>
