# TwinDesk as the reference

Weave is a new Rust implementation. It is not a fork. TwinDesk
([InukaAsith/TwinDesk](https://github.com/InukaAsith/TwinDesk), GPL-3.0-only) is the reference
for **which features exist, how they behave, and what their tests check**.

## Pinned commit

| | |
|---|---|
| Commit | `100434394f6740c200fc1f88b385e0f10cad5e7e` (short `1004343`) |
| Date | 2026-12-20 (TwinDesk v3.3.5 plus later main) |

Only a reader opens it, never somebody who writes our code (`AGENTS.md`). Without the large media files:

```sh
git clone --filter=blob:none --no-checkout https://github.com/InukaAsith/TwinDesk twindesk
cd twindesk && git checkout 100434394f6740c200fc1f88b385e0f10cad5e7e
```

Only the architect moves this pin, in its own commit, and says so in the plan that needs it.

## Where things are in TwinDesk

| What | Where |
|---|---|
| Feature descriptions users see | `README.md`, `docs/guide/*.md`, `docs/guide/known-limitations.md` |
| Wire protocol (input lane, files) | `docs/protocol.md`, `docs/capabilities.md` |
| Every session message type | `shared/protocol.js` |
| Security model | `SECURITY.md`, `docs/guide/privacy-and-security.md` |
| Linux behaviour (our main reference) | `linux/*.js`, `linux-helper/src/*.c` |
| macOS behaviour | `mac/*.js`, `mac-helper/*.swift` |
| Input lane in Rust | `native/tdfast/src/*.rs`, test vectors `shared/test/inputlane-vectors.json` |
| Tests | `shared/test/*.js` (290 files, run with `node <file>`), `linux/mesh/test`, `mac/test` |

## How a plan uses TwinDesk

A plan for something that TwinDesk has, too, can name three things there, mostly under "References":

1. **Behaviour:** source files and docs that define what the feature does. They are for the reader; the author gets
   the reader's notes.
2. **Tests to port** (the name in older plans): test files that say which cases matter, for the reader, too. Every case gets a
   test of our own, or a written "n/a" with a reason in the PR (see `AGENTS.md`).
3. **Differences:** places where Weave deliberately behaves differently, and why. The
   common ones are listed below so plans do not repeat them.

## Standing differences from TwinDesk

| TwinDesk | Weave | Why |
|---|---|---|
| Electron app plus native helpers | One Rust daemon, with a settings window and media process that run only when needed | Lightness |
| Own protocol: UDP beacon on 47801, WSS on 47800, RSA certificates, `pair.*` | KDE Connect protocol v8: UDP/TCP 1716, TLS, `kdeconnect.pair` for phones, plus `deskweave.*` packets between computers, also for pairing them | Phones use the stock KDE Connect app from F-Droid; no phone code to maintain |
| TwinDesk Android app | KDE Connect Android app, plus ADB and scrcpy for screen, apps, camera and mic | Same reason; works on LineageOS without Google services |
| Input lane key sent inside `welcome` | Input lane keys derived from the TLS session (exporter) | Key never travels in a message |
| iOS app, Android TV, AirPlay, Full KVM login screen | Not planned for now | Out of current platform scope |
| 30+ interface languages | English only at first | Later milestone |
| Self-updater | Later | Until then a new version is installed by hand (`docs/install.md`) |

## No copied code

TwinDesk shows what a feature does. The code is our own: not copied, translated or reworded, see
`AGENTS.md`. Files that already say `// Derived from TwinDesk ...` keep that line until they are
written again (issue #59).
