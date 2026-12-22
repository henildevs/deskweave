# 05: Feature switches

## Goal

Every feature can be turned off in three places:

| Layer | Who sets it | What it saves |
|---|---|---|
| **Build** (Cargo feature) | whoever builds or packages | binary size, code memory, dependencies |
| **Runtime switch** (`config.json`, CLI, later the settings window) | the user | CPU, allocated memory, sockets, tasks |
| **Policy** (a system file only an admin can write) | an administrator | locks a feature off; the user cannot turn it on |

The official builds include every feature. Each one stays off until the user turns it on, as
now. A user who never turns on mouse sharing pays nothing for it at runtime. A packager who
leaves it out of the build saves its size too.

## The feature list

One table in code, `crates/deskweave/src/features.rs`. It is the only place a feature is
declared. Each entry gives:
- its id;
- its Cargo feature;
- its runtime default (always off);
- the features it needs;
- its packet types for the capability lists;
- a short label.

| Id | Cargo feature | Needs | Added in |
|---|---|---|---|
| `mdns` | `mdns` | | 02b |
| `clipboard` | `clipboard` | | 03 |
| `clipboard-images` | `clipboard-images` | `clipboard`, payload | 03b |
| `kvm-receive` | `kvm` | | 04a |
| `kvm-portal` | `kvm-portal` (build only: zbus and ashpd for GNOME/KDE Wayland) | `kvm` | 04a |
| `kvm-send` | `kvm` | | 04b |

Later plans add their own rows: files, notifications, phone tools, messages, screens, sound and
remote apps.

The core cannot be switched off, because it is what every feature runs on:
- identity;
- discovery broadcast;
- links;
- pairing;
- the control socket;
- payload transfer, which is built when any feature that uses it is built.

## Build layer

- Cargo features in `crates/deskweave/Cargo.toml`:
  - `default = ["full"]`, where `full` lists every feature;
  - each feature makes its dependencies `optional = true` and pulls them in with `dep:`.
- The code of a feature lives behind `#[cfg(feature = "...")]` at module level, not scattered
  through functions. When a feature is not built, its module is replaced by a stub that reports
  "not built in".
- `deskweave features` shows a feature that is not built as `not built in`, and turning it on
  fails with `feature '<id>' is not built into this program`.
- Every feature combination must compile.

## Runtime layer

- **Config:** each feature keeps its own section, as now (for example `clipboard.sync`,
  `kvm.receive`). A missing key means off.
- **CLI:**
  - `deskweave features` lists every feature with its state (`on`, `off`, `locked off`,
    `not built in`), who set it (`default`, `user` or `policy`) and its measured idle cost.
  - `deskweave feature on <id>` and `deskweave feature off <id>`.
  - The existing per-feature commands keep working.
- **Control command:** `features` returns that list, and `feature` with `{"id", "on"}` sets one.
  This is what the settings window (milestone 06) will use.
- **Turning a feature on** first turns on what it needs, and says so.
- **Turning a feature off:**
  - also turns off what needs it, and says so;
  - stops the feature's tasks, closes its sockets, drops its backends and frees its buffers,
    before the command answers;
  - always succeeds, even if saving the config fails (PR #14 review finding S4).
- **Capability lists:** a feature that is off is not listed in `incomingCapabilities` or
  `outgoingCapabilities` for new links. On existing links, packets for an off feature are
  dropped and logged at `debug`.

## Policy layer

- **Where the file lives:**
  - Linux: `/etc/deskweave/policy.json`.
  - macOS: `/Library/Application Support/Deskweave/policy.json`.
  - Overridden only by `DESKWEAVE_POLICY_FILE`, which is for tests.
- **Format:** `{"features": {"<id>": "off" | "allow"}}`. A missing entry means `allow`, and
  unknown ids are ignored with a `warn`.
- **Read:** at start-up and on `SIGHUP`, and nowhere else (no file watching).
- **Locked off:**
  - the feature cannot be turned on, by the user or by a peer;
  - `deskweave feature on` fails with `feature '<id>' is turned off by your administrator`;
  - a running feature that becomes locked is turned off when the policy is reloaded.
- **Trust:**
  - The policy file must be owned by root and must not be writable by group or others; otherwise
    it is ignored with an `error` log.
  - A policy can only turn features off, never on. So a broken or missing file can never turn
    something on.

## Port from TwinDesk

At commit `1004343`:
- `shared/test/lazy-features.js` and `shared/test/modules.js`;
- the module registry in `linux/settings.js` and `linux/store.js`.

Each case is `ported` or `n/a` with a reason. TwinDesk has no build layer or policy layer; those
parts are Deskweave's own.

## Tests

- **Unit, `features`:**
  - turning a feature on also turns on what it needs, and turning it off also turns off what
    needs it;
  - a policy lock beats the user and beats a peer;
  - policy parsing, with unknown ids and a bad file;
  - the ownership and mode checks on the policy file;
  - capability lists for each combination of switches.
- **Integration:**
  - With every feature off, the daemon advertises only core capabilities.
  - Turning `clipboard` on then off leaves no clipboard task or connection: thread count, open
    file descriptors and allocated memory return to their earlier values, within 64 KiB.
  - Locked off by policy: `feature on` fails with the message, and `features` shows
    `locked off` and `policy`.
  - `SIGHUP` after the policy changes turns the feature off while it runs.
- **Build:** CI compiles every feature on its own and with no features
  (`cargo hack check --each-feature --no-dev-deps`, in the lint job).

## CI and budgets

- The budget report gets one line per feature: idle allocated memory (`RssAnon`) with only that
  feature on, against all features off. These numbers fill the "cost" column of
  `deskweave features`, which comes from a table generated in CI and checked into the repo.
- New budget row: the **minimal build** (`--no-default-features`), so the cost of the core alone
  is always visible.
- The memory gate also checks `RssAnon` (PR #14 review finding L1).

## Rule for every later plan

Each plan adds a "Feature switch" section that gives:
- the feature id, Cargo feature, what it needs and its packet types;
- what turning it off stops and frees;
- its budget line.

AGENTS.md is updated to say a feature without a row in `features.rs` will not be merged.

## Done when

- [ ] `features.rs` lists every existing feature, and nothing else declares one.
- [ ] Every feature combination builds, and CI proves it.
- [ ] `deskweave features` and `deskweave feature on|off` work, and turning a feature off frees
  what it used (the integration test).
- [ ] The policy file locks features off on Linux and macOS, with the trust checks.
- [ ] The budget report has the per-feature and minimal-build lines.
- [ ] `docs/architecture.md` describes the three layers, and AGENTS.md has the new rule.
