# 01: Workspace, daemon skeleton, control socket, CI and budgets

> **Built.** Versions, limits and the control commands are those of the first days. Today's: `Cargo.toml`, `rust-toolchain.toml`,
> `scripts/budget.sh` and `docs/architecture.md`.

## Goal

A Cargo workspace whose daemon `deskweaved` starts, keeps exactly one control socket per user,
answers `status` and `shutdown`, and stops cleanly. The command-line tool `deskweave` talks to
it. CI builds, lints, tests and **measures** both on Linux and on Intel macOS from the first
commit, so every later task is held to the lightness budgets.

No networking to other devices, no UI and no features yet.

## TwinDesk references (commit `1004343`)

**Behaviour**
- `docs/local-api.md`: TwinDesk's local control for scripts. Our control socket replaces it.
  Only the idea carries over: same user only, off-network, simple JSON calls. We use a Unix
  socket instead of HTTP plus a bearer key, because socket permissions already restrict it to
  the user.
- `shared/watchdog.js`: how TwinDesk notices a stuck main thread. Not built now. Read it only
  for the rule that a computer waking from sleep is not a stall (see Tests to port).

**Tests to port**
- `shared/test/lazy-features.js`: port its **rule**, not its file list. A test in this task
  checks that `crates/deskweave/Cargo.toml` depends on nothing outside the allowed list below,
  so heavy libraries cannot creep into the daemon. Every other case is n/a (they test Electron
  module loading).
- `shared/test/watchdog.js`: all cases n/a for this task (no watchdog yet). List them in the PR
  table as "n/a: watchdog not in scope (01)".

**Differences**
- TwinDesk's Local API is off until switched on, writes a key file and uses a random port. Ours
  is always on, because the UI and CLI need it, and is protected by file permissions.

## Files to create

```
Cargo.toml                       workspace
rust-toolchain.toml
deny.toml
.gitignore
crates/deskweave-core/Cargo.toml
crates/deskweave-core/src/lib.rs
crates/deskweave-core/src/paths.rs
crates/deskweave-core/src/ipc.rs
crates/deskweave/Cargo.toml
crates/deskweave/src/bin/deskweaved.rs
crates/deskweave/src/bin/deskweave.rs
crates/deskweave/src/daemon.rs
crates/deskweave/src/lib.rs
crates/deskweave/tests/lifecycle.rs
crates/deskweave/tests/deps.rs
scripts/budget.sh
.github/workflows/ci.yml
```

Do not create crates, folders or files for later milestones.

## Workspace

`Cargo.toml` (root):

```toml
[workspace]
resolver = "3"
members = ["crates/deskweave-core", "crates/deskweave"]

[workspace.package]
version = "0.1.0"
edition = "2024"
license = "GPL-3.0-only"
rust-version = "1.100"
repository = "https://github.com/withweave/weave"

[profile.release]
opt-level = 3
lto = "fat"
codegen-units = 1
panic = "abort"
strip = "symbols"
```

Each crate's `Cargo.toml` uses `version.workspace = true`, `edition.workspace = true`,
`license.workspace = true`, `rust-version.workspace = true`, `publish = false`.

`rust-toolchain.toml`:

```toml
[toolchain]
channel = "1.100.1"
components = ["rustfmt", "clippy"]
targets = ["x86_64-unknown-linux-gnu", "x86_64-apple-darwin"]
profile = "minimal"
```

`.gitignore`: `/target`.

## Dependencies (exact, nothing else)

`crates/deskweave-core`:

| Crate | Version | Features |
|---|---|---|
| `serde` | `=1.0.230` | `derive` |
| `serde_json` | `=1.0.157` | default |

`crates/deskweave`:

| Crate | Version | Features |
|---|---|---|
| `deskweave-core` | path | |
| `tokio` | `=1.55.0` | `default-features = false`, features `rt`, `net`, `io-util`, `signal`, `time`, `macros` |
| `serde_json` | `=1.0.157` | default |
| `log` | `=0.4.35` | default |
| `env_logger` | `=0.11.13` | `default-features = false` |

Dev-dependencies of `crates/deskweave`: `tempfile` `=3.27.0`.

This is the **allowed list** that `tests/deps.rs` enforces for `crates/deskweave` (normal
dependencies only): `deskweave-core`, `tokio`, `serde_json`, `log`, `env_logger`. The test
reads `crates/deskweave/Cargo.toml` as text, collects the names under `[dependencies]`, and
fails if any name is not on the list, with the message
`dependency <name> is not allowed in the daemon; see docs/architecture.md section 3`.
It parses only lines of the form `name = ...` or `name.workspace = ...` between
`[dependencies]` and the next `[` header. No TOML crate.

## `deskweave-core`

### `lib.rs`
- `pub mod paths; pub mod ipc;`
- `pub const VERSION: &str = env!("CARGO_PKG_VERSION");`

### `paths.rs`
- `pub fn runtime_dir() -> Result<PathBuf, PathError>`
  1. If `DESKWEAVE_RUNTIME_DIR` is set and not empty, return it.
  2. Linux (`cfg(target_os = "linux")`): `$XDG_RUNTIME_DIR/deskweave`. If `XDG_RUNTIME_DIR` is
     unset or empty, return `PathError::NoRuntimeDir`.
  3. macOS: `$TMPDIR/deskweave`. If `TMPDIR` is unset or empty, `PathError::NoRuntimeDir`.
- `pub fn socket_path() -> Result<PathBuf, PathError>`: `runtime_dir()?.join("ctl.sock")`.
- `pub enum PathError { NoRuntimeDir }` with `Display`:
  `"no runtime folder: set XDG_RUNTIME_DIR (Linux) or TMPDIR (macOS), or DESKWEAVE_RUNTIME_DIR"`.
  Implements `std::error::Error`.
- Config and data folders are **not** added now (no user yet).

### `ipc.rs`: the control protocol, version 1

One JSON object per line, UTF-8, `\n`-terminated. A line longer than `MAX_LINE` (1 MiB since 07b)
(the `\n` not counted) is an error.

Request:

```json
{"id": 1, "cmd": "status"}
```

Successful response:

```json
{"id": 1, "ok": true, "result": {"version": "0.1.0", "pid": 4242, "uptime_ms": 1234, "ipc": 1}}
```

Error response:

```json
{"id": 1, "ok": false, "error": {"code": "unknown_cmd", "message": "unknown command: frob"}}
```

Types (all `serde` derive):
- `pub const IPC_VERSION: u32 = 1;`
- `pub struct Request { pub id: u64, pub cmd: String }`. Unknown fields are ignored.
- `pub struct Response { pub id: u64, pub ok: bool, pub result: Option<serde_json::Value>, pub error: Option<ErrorBody> }`.
  Serialise with `#[serde(skip_serializing_if = "Option::is_none")]` on `result` and `error`.
- `pub struct ErrorBody { pub code: ErrorCode, pub message: String }`
- `pub enum ErrorCode` serialised in `snake_case`: `BadRequest`, `UnknownCmd`, `TooLarge`.
- `pub fn ok(id: u64, result: serde_json::Value) -> Response` and
  `pub fn err(id: u64, code: ErrorCode, message: impl Into<String>) -> Response`.
- `pub fn encode(r: &Response) -> Vec<u8>`: JSON plus `\n`. Same for `encode_request(&Request)`.
- `pub fn decode_request(line: &[u8]) -> Result<Request, Response>`: on invalid JSON or a
  missing `id`/`cmd`, returns `Err(err(0, BadRequest, "<serde message>"))`. If `id` parses but
  `cmd` is missing, the error carries that `id`.
- `pub fn decode_response(line: &[u8]) -> Result<Response, String>`.

Commands in version 1:

| `cmd` | `result` | Effect |
|---|---|---|
| `status` | `{"version", "pid", "uptime_ms", "ipc"}` | none |
| `shutdown` | `{"stopping": true}` | daemon sends the response, then stops (see below) |

Anything else gets `unknown_cmd` with message `unknown command: <cmd>` (the command truncated to
64 characters).

## `deskweaved` (daemon)

`src/bin/deskweaved.rs` stays tiny: it parses arguments, starts logging, builds the runtime and
calls `deskweave::daemon::run()`. The logic lives in `src/daemon.rs` (exported through
`src/lib.rs` as `pub mod daemon;`).

**Arguments** (by hand, `std::env::args`):
- none: run.
- `--version` / `-V`: print `deskweaved 0.1.0` and exit 0.
- `--help` / `-h`: print usage (below) and exit 0.
- anything else: print `deskweaved: unknown argument '<arg>'` and the usage to stderr, exit 2.

Usage text:

```
Usage: deskweaved [--version] [--help]
Runs the Deskweave background service. Control it with `deskweave`.
Environment: DESKWEAVE_LOG (log filter, default info), DESKWEAVE_RUNTIME_DIR.
```

**Logging:** `env_logger::Builder::from_env(env_logger::Env::new().filter_or("DESKWEAVE_LOG", "info"))`,
to stderr.

**Runtime:** `tokio::runtime::Builder::new_current_thread().enable_io().enable_time().build()`.
No multi-thread runtime, no `spawn_blocking`, no `tokio::fs`. Filesystem work at startup uses
`std::fs` before the runtime starts.

**Startup, in this order:**
1. `paths::runtime_dir()`. On error: log the error at `error`, exit 2.
2. Create the folder with `std::fs::DirBuilder::new().recursive(true).mode(0o700)`, then set
   its mode to `0o700` explicitly (it may have existed). Failure: exit 1.
3. If `ctl.sock` exists, try to connect with a 500 ms timeout:
   - connected: log `deskweaved is already running (socket <path>)` at `error`, exit 3;
   - refused or not a socket: log `removing stale socket <path>` at `warn`, delete it.
4. Bind a `tokio::net::UnixListener` on it, then set the socket's mode to `0o600`.
5. Log `ready socket=<path> pid=<pid>` at `info`. Tests wait for this line.

**Serving:** accept connections in a loop. Each connection is handled in its own
`tokio::task::spawn_local` task inside a `tokio::task::LocalSet`. A connection may send many
requests, answered in order. Read lines with a buffered reader:
- A line over `MAX_LINE`: answer `too_large` (id 0) and close the connection.
- A connection idle for 30 s with no request: close it silently.
- Invalid request: answer the `bad_request` error and keep the connection open.
- `shutdown`: write the response, flush, then start stopping.

**Stopping** (on `shutdown`, `SIGTERM` or `SIGINT`, using `tokio::signal::unix`):
1. Stop accepting. Remove `ctl.sock`.
2. Log `stopped` at `info`.
3. Exit 0. Open connections are dropped; do not wait for them.

**Exit codes:** 0 success, 1 runtime error, 2 bad arguments or environment, 3 already running.

**Idle behaviour:** while nobody is connected the daemon must use no CPU. No timers run except
the per-connection 30 s idle timeout.

## `deskweave` (command-line tool)

Arguments by hand:

| Command | Output (stdout) | Exit |
|---|---|---|
| `deskweave status` | `deskweaved 0.1.0 is running (pid 4242, up 12 s)` | 0 |
| `deskweave status --json` | the `result` object as one line of JSON | 0 |
| `deskweave stop` | `stopped` once the socket file is gone (wait up to 5 s, checking every 50 ms) | 0 |
| any of the above when the daemon is not running | `deskweaved is not running` (stderr) | 1 |
| `deskweave --version` / `-V` | `deskweave 0.1.0` | 0 |
| `deskweave --help` / `-h` / no arguments | usage (below) | 0 for `--help`, 2 for no arguments |
| anything else | `deskweave: unknown command '<x>'` plus usage (stderr) | 2 |

"Not running" means the socket is missing, or connecting fails with refused / not found.
Uptime is printed in whole seconds. The tool uses plain `std::os::unix::net::UnixStream` with
2 s read and write timeouts. No tokio in the tool's code path (it is linked into the same
package, which is fine; just do not start a runtime).

If the daemon answers `ok: false`, print `error: <message>` to stderr and exit 1. If the
response cannot be decoded, print `error: bad response from deskweaved` and exit 1.

Usage text:

```
Usage: deskweave <command>
Commands:
  status [--json]   Show whether deskweaved is running
  stop              Stop deskweaved
Options: --version, --help
```

## Tests

All tests set `DESKWEAVE_RUNTIME_DIR` to a fresh `tempfile::TempDir`. On macOS the temp path can
be long; a Unix socket path must stay under 104 bytes, so create the temp folder with
`tempfile::Builder::new().prefix("dw").tempdir_in("/tmp")`. Use the same on Linux.

**Unit tests in `deskweave-core`:**
1. `encode` then `decode_response` round-trips an `ok` and an `err` response.
2. `decode_request` on `{"id":7,"cmd":"status","extra":1}` gives id 7, cmd `status`.
3. `decode_request` on `not json` gives `bad_request` with id 0.
4. `decode_request` on `{"id":9}` gives `bad_request` with id 9.
5. `ErrorCode::UnknownCmd` serialises as `"unknown_cmd"`, `TooLarge` as `"too_large"`.
6. `runtime_dir()` returns `DESKWEAVE_RUNTIME_DIR` when set. (Environment-changing tests must
   not run in parallel with each other: put all of them in one `#[test]` function.)

**Integration tests in `crates/deskweave/tests/lifecycle.rs`** (start the real binaries through
`env!("CARGO_BIN_EXE_deskweaved")` and `env!("CARGO_BIN_EXE_deskweave")`; wait for the `ready`
line on the daemon's stderr with a 5 s limit; kill any child left over in a `Drop` guard):
1. `status` prints the running line and exits 0; `status --json` prints JSON with
   `version == "0.1.0"`, `ipc == 1` and the daemon's real pid.
2. A second `deskweaved` with the same runtime folder exits with code 3 and the
   already-running message; the first keeps answering `status`.
3. `deskweave stop` exits 0 and prints `stopped`; the daemon exits 0; `ctl.sock` is gone.
4. `SIGTERM` to the daemon: exit 0 and `ctl.sock` gone. Same for `SIGINT`. (Send the signal
   with `std::process::Command::new("kill")`; no extra crates.)
5. Stale socket: create a regular file named `ctl.sock`; the daemon starts, logs the warning,
   and `status` works.
6. Permissions: the runtime folder is `0700` and `ctl.sock` is `0600`.
7. With the daemon stopped, `deskweave status` prints `deskweaved is not running` and exits 1.
8. One connection sends `{"id":1,"cmd":"frob"}\n`, then `not json\n`, then
   `{"id":2,"cmd":"status"}\n` and gets `unknown_cmd`, `bad_request`, then a good `status`, in
   that order, on the same connection.
9. A 70 000-byte line gets one `too_large` response, then the connection is closed by the
   daemon.
10. `deskweaved --version`, `deskweave --version`, unknown arguments (exit 2), and
    `deskweave` with no arguments (exit 2).
11. With `XDG_RUNTIME_DIR` and `DESKWEAVE_RUNTIME_DIR` both removed from the environment
    (Linux only, `#[cfg(target_os = "linux")]`): `deskweaved` exits 2.

**`crates/deskweave/tests/deps.rs`:** the allowed-dependency check described under Dependencies.

## `scripts/budget.sh`

Bash, `set -euo pipefail`, runs on Linux and macOS. Usage:
`scripts/budget.sh <target-dir>`, for example `scripts/budget.sh target/release`. It expects
release binaries there.

Budgets for this task (today's stand in `scripts/budget.sh`):

| Check | Linux | macOS Intel |
|---|---|---|
| `deskweaved` file size | ≤ 2 621 440 bytes (2.5 MiB) | ≤ 2 621 440 bytes |
| `deskweave` file size | ≤ 2 621 440 bytes | ≤ 2 621 440 bytes |
| `deskweaved` RSS after 10 s idle | ≤ 5 120 KiB | ≤ 8 192 KiB |
| `deskweaved` CPU time used during 30 s idle | ≤ 20 ms | ≤ 20 ms |
| `deskweaved` thread count | = 1 | not checked |

Method:
1. Make a runtime folder with `mktemp -d /tmp/dwb.XXXXXX` and export `DESKWEAVE_RUNTIME_DIR`.
2. Start `deskweaved` in the background; wait up to 5 s for `ctl.sock` to exist.
3. Run `deskweave status` once (so the accept path has run), then sleep 10 s.
4. RSS: `ps -o rss= -p <pid>` (KiB on both systems).
5. CPU: read the daemon's CPU time, sleep 30 s, read again, take the difference.
   - Linux: fields 14 and 15 (utime, stime) of `/proc/<pid>/stat`, in clock ticks; convert
     with `getconf CLK_TCK`.
   - macOS: `ps -o time= -p <pid>`, which looks like `0:00.01`; convert to milliseconds.
6. Threads (Linux): the `Threads:` line of `/proc/<pid>/status`.
7. File sizes: `wc -c < <file>`.
8. Stop the daemon with `deskweave stop`, remove the temp folder (also on failure, with
   `trap`).
9. Print a Markdown table: check, measured, budget, `ok` or `OVER`. If `GITHUB_STEP_SUMMARY`
   is set, append the same table to it, under a heading `Budget: <uname -s> <uname -m>`.
10. Exit 1 if any check is `OVER`.

The 40 s of sleeping is allowed here; it is not a test.

## CI: `.github/workflows/ci.yml`

- Name `ci`. Triggers: `pull_request`, `push` to `main`, `workflow_dispatch`.
- `permissions: contents: read`.
- `concurrency: group: ci-${{ github.ref }}`, `cancel-in-progress: true`.
- Pin every action to the full commit SHA of the release named here, with the tag as a
  comment: `actions/checkout` v7.0.1, `Swatinem/rust-cache` v2.9.3,
  `EmbarkStudios/cargo-deny-action` v2.1.5.
- The runners already have `rustup`; `rust-toolchain.toml` makes it install 1.100.1. Run
  `rustup show active-toolchain` as the first step after checkout. No toolchain action.

Jobs:

| Job | Runner | Steps |
|---|---|---|
| `lint` | `ubuntu-24.04` | checkout, rust-cache, `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings` |
| `deny` | `ubuntu-24.04` | checkout, cargo-deny-action with `command: check` |
| `linux` | `ubuntu-24.04` | checkout, rust-cache, `cargo test --workspace --locked`, `cargo build --release --locked`, `scripts/budget.sh target/release` |
| `macos-intel` | `macos-26-intel` | same as `linux`, plus `file target/release/deskweaved` must contain `x86_64` (fail otherwise) |

If `macos-26-intel` cannot get a runner on a public repo, use `macos-15-intel` and say so under
Deviations. Commit `Cargo.lock`.

## `deny.toml`

```toml
[graph]
targets = ["x86_64-unknown-linux-gnu", "x86_64-apple-darwin"]

[licenses]
allow = [
  "MIT", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "BSD-2-Clause", "BSD-3-Clause",
  "ISC", "Zlib", "Unicode-3.0", "CC0-1.0", "0BSD", "BSL-1.0", "MPL-2.0",
  "GPL-3.0-only", "GPL-3.0-or-later", "LGPL-2.1-or-later", "LGPL-3.0-or-later",
]
confidence-threshold = 0.9

[advisories]
yanked = "deny"

[bans]
multiple-versions = "warn"
wildcards = "deny"

[sources]
unknown-registry = "deny"
unknown-git = "deny"
```

Path dependencies inside the workspace count as wildcards for cargo-deny unless they have a
version. Give `deskweave-core` in `crates/deskweave/Cargo.toml` both `path` and
`version = "0.1.0"`. If cargo-deny still complains, add `allow-wildcard-paths = true` under
`[bans]` and note it under Deviations.

## Done when

- [ ] Every file under "Files to create" exists, and no others (besides `Cargo.lock`).
- [ ] Dependencies match the tables exactly; `tests/deps.rs` passes.
- [ ] `deskweaved` and `deskweave` behave as specified, including messages and exit codes.
- [ ] All unit and integration tests listed above exist and pass on Linux and macOS Intel.
- [ ] `lint`, `deny`, `linux` and `macos-intel` jobs are green.
- [ ] `scripts/budget.sh` passes on both platforms; its output is in the PR body.
- [ ] Every `.rs` file has the SPDX header.
- [ ] PR body follows the template, with the TwinDesk mapping for `lazy-features.js` and
      `watchdog.js`.
