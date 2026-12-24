# Weave

Your computers and your phone, working as one desk, in one light Rust app.

One mouse and keyboard across computers, a shared clipboard, files, screens, sound and
notifications, plus your Android phone (LineageOS included, no Google services needed) through
the KDE Connect app.

The command, the packages, the folders and this repository are called `deskweave`: other programs already
have a command `weave`.

**[Install Weave](docs/install.md)** on Linux or a Mac.

**Status:** an early version, so things may still change. Connect two computers, then share the clipboard, files and
folders, and one mouse and keyboard, in both directions. Windows is being built; screens and sound come later.
[Progress](https://github.com/henildevs/deskweave/wiki/Progress) is updated by itself.

- Targets: Linux (X11 and Wayland) and macOS 13+ (Intel and Apple silicon), with Android and LineageOS phones.
- Feature reference: [TwinDesk](https://github.com/InukaAsith/TwinDesk). Weave is a new
  implementation, not a fork. See [docs/twindesk-reference.md](docs/twindesk-reference.md).
- How it gets built, roadmap and status, with diagrams: [the wiki](https://github.com/henildevs/deskweave/wiki).
- Every feature can be turned off, also by an administrator: [docs/features.md](docs/features.md).
- Design: [docs/architecture.md](docs/architecture.md). Roadmap: [docs/plan/00-roadmap.md](docs/plan/00-roadmap.md).
- Contributors and coding agents: read [AGENTS.md](AGENTS.md) first.

Building it on a Mac (13 or newer): `scripts/mac-app.sh` builds `Weave.app` and puts it into
Applications. An older `Deskweave.app` made by it is removed.
If Rust is missing, it gets it from [rustup.rs](https://rustup.rs) first.

Licence: GPL-3.0-only. See [LICENSE](LICENSE).
