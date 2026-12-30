# Rules for the coding agent

You implement. You do not design. Every design decision is already made in the plan for your
task. When the plan is silent, wrong or impossible, you ask (see "When the plan does not cover
something") instead of deciding.

## What to read, in this order

1. The GitHub issue you were given. It names one plan file.
2. That plan file in `docs/plan/`. It is the source of truth for scope, files, interfaces,
   dependencies, tests and what "done" means.
3. `docs/architecture.md`. It holds the decisions every task must respect.
4. `docs/twindesk-reference.md`: what TwinDesk does, and where we differ.
5. `docs/review.md`: the gates your PR must pass. Meet gate 1 before marking it ready.

## TwinDesk is the reference for behaviour and tests

- **Whoever writes our code does not open the sources of TwinDesk or of any other program that solves the same problem,
  whatever its licence.** What a feature does
  comes from the plan and from `docs/twindesk-reference.md`. Where that is not enough, ask for a reader: somebody who writes
  none of our code reads there, TwinDesk at the pinned commit, and notes behaviour, cases and methods in own words, with the
  project and its licence: no code, no names, no comments, no tables. You get these notes and not the source. A method
  is taken only if it is better than ours, and light.
- **Cover the same cases.** The notes for a plan also say which cases the tests of TwinDesk look at. For every one write a
  test of your own that would notice the same mistake, or mark it not applicable with a one-line reason. Put the full
  list in the PR body (see the template).
- **Write your own code**, and design its structure yourself. Take key codes, formats and protocols from their official
  documents. The project must become free of the GPL (issue #59).
- If a part still follows TwinDesk's code closely, say so in the PR, and put this line under the
  SPDX header of the file:
  `// Derived from TwinDesk (GPL-3.0-only) @ <short sha>: <path>[, <path>]`
  For another program the same with its name and licence, and its `SPDX-FileCopyrightText` lines below.
  Never remove such a line without a rewrite.
- Add no dependency under the GPL.
- TwinDesk features the plan does not ask for are out of scope, however easy they look.

## Patterns to copy

Look here before you invent something. If it is already there, use it.

1. **One table, one gate:** a row for each feature in `features.rs`, and `Features::allows` is the only question about rights.
2. **Rules without the system:** `kvm/crossing.rs`, `receiver.rs`, `drive.rs` get the time passed in and call no system, and
   `carry.rs` asks the system through a trait. So every computer can test them. What talks to the system stays thin.
3. **An enum of systems, with one that only records**, for tests: `Backend` in `kvm/mod.rs`, `Capture` in `kvm/capture.rs`.
4. **One task owns the state:** `kvm/service.rs`.
5. **One way to change rights:** `change_rights` in `app.rs`.
6. **Errors:** `Refusal` or `Reason` for what a person will read: a word for the program and a sentence for the person. An
   enum where the code decides by it. `String` only for what goes to the log.
7. **The window first reads, then decides, then draws:** `answers.rs`, `state.rs`, then the drawing.
8. **A limit is a named constant**, with its reason beside it.
9. **A new answer of the daemon is a struct** in `deskweave-core/src/ipc.rs`, like `Status`, and not a loose `json!`.

A new feature touches: `Cargo.toml`, `features.rs`, `packet.rs`, `identity.rs`, `devices.rs`, `link.rs`, `app.rs`, `daemon.rs`, `lib.rs`,
`control/` (a file of its own, and the list of commands in `docs/architecture.md`), `changes.rs` if it has a state that people see, the
command, the window, the tests, `docs/features.md`, `docs/protocol.md`, `docs/architecture.md` and `CHANGELOG.md`. With a new
library also `tests/deps.rs`, and if it costs memory or time at rest, the budget scripts: only the architect changes a limit there.

## Hard rules

- Stay inside the files and crates the plan lists. `Cargo.lock` may change.
- Add no dependency, feature flag, thread, timer, background task or polling loop that the plan
  does not list. Pin versions exactly as the plan gives them.
- Do not change interfaces, wire formats, file paths, exit codes or messages the plan specifies.
- Never weaken, skip or delete a test, a budget in `scripts/budget.sh`, or a CI check to make CI
  pass. If a budget cannot be met, report the measured number under **Different from the plan**.
- `cargo fmt --all`, `cargo clippy --all-targets -- -D warnings` and `cargo test` must pass locally
  and in CI. No `#[allow(...)]` without a comment saying why.
- The window is always a command of its own: the same with `-p deskweave-ui -p deskweave-cloth`. Never `--workspace`:
  built together, the daemon would get libraries of the window and grow. Its tests draw much, so add
  `--profile drawn` to `cargo test`: they need 40 % of the time. The program for the screen is one more: `-p deskweave-media`.
- Every `.rs` file starts with `// SPDX-License-Identifier: GPL-3.0-only`.
- No `unwrap()` outside tests. Use `expect("<why this cannot fail>")` only for true invariants.
- No `unsafe` unless the plan allows it. Every `unsafe` block gets a `// SAFETY:` comment.
- Never log secrets, private keys, pairing tokens, clipboard contents, file contents or
  notification text. Device names and IDs may be logged at `debug`.
- Files holding keys or trust data are created with mode `0600`, their folders `0700`.
- Tests use only loopback networking and temporary folders. No real hardware, no internet, no
  sleeping longer than the plan allows.
- Features are off by default; only `mdns`, `icon` and `arrivals` are on from the start. A feature that is off starts no task, opens no socket and loads
  no heavy library.
- Every feature has one row in `crates/deskweave/src/features.rs`, a Cargo feature, and is allowed by
  the user for each paired device; the policy file can lock it off (plans 05 and 05c). Its packet
  types stand in that row, so that the one gate (`Features::allows`) covers them. Code for a
  feature sits behind its Cargo feature at module level. A feature without all three will not be merged.
  A row with `global` belongs to no device: it has a switch for the whole computer instead.

## When the plan does not cover something

Do not guess. Implement everything else, then list the problem under **Different from the plan** in the PR body: what you
hit, the options you see, and what you did for now (only the most conservative option, or nothing). The architect answers
in the review and may update the plan.

## Branches, commits and pull requests

- One issue, one branch, one PR. Branch: `task/<NN>-<slug>`, for example `task/01-skeleton-ci`.
- PR title: `<NN>: <plan title>`. Body: fill in `.github/pull_request_template.md` fully,
  including `Closes #<issue>`.
- Commit messages: imperative, one topic each, for example `daemon: add control socket`.
- If a program changed, put the numbers of `scripts/budget.sh` for each platform into the PR body.
- CI runs only on pull requests, so open the PR as a **draft** as soon as the branch builds.
  When all CI jobs are green, fill in the numbers and **Done when**, then mark it
  **ready for review**. The architect reviews only PRs that are ready.
- If a review asks for changes, push new commits to the same branch, then reply to each review
  comment saying what changed. Do not force-push after review has started. If `main` moved,
  merge `main` into your branch (no rebase).
- Never merge. The architect reviews and merges.
- The architect may push review fixes to your branch as `henilptel`. Before you push again,
  pull your branch first (`git pull --no-rebase`). Never revert, rewrite or squash the
  architect's commits.
