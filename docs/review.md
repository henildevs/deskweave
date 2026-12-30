# How work is reviewed

Every change passes these gates, whoever wrote it. What it touches decides how many reviewers it
gets (gate 2), so that small changes are quick and risky ones get everything. The architect plans,
and coding agents implement in parallel, each in its own git worktree. **No one reviews their own
work:** each review is done by a fresh agent that gets the plan and the diff, but not the author's
reasoning.

```mermaid
flowchart LR
    G0["0 Plan review<br/>before coding"] --> G1["1 Author checks<br/>local and CI green"] --> G2["2 Independent review<br/>one to four reviewers,<br/>by what changed"]
    G2 --> G3["3 Verify findings<br/>drop false alarms"] --> G4["4 Fix<br/>a test per fix"] --> G5["5 Architect sign-off<br/>reads the whole diff"] --> G6["6 Hands-on checkpoint<br/>real devices"]
```

## 0. Plan review, before any code

A fresh reviewer reads the new plan against TwinDesk at the pinned commit,
`docs/architecture.md` and the code on `main`. It reports:
- behaviour or tests the plan missed;
- contradictions with the architecture;
- steps that cannot work as written.

The architect fixes the plan before an implementer starts.

## 1. Author checks

The PR is marked ready only when all of the following hold:
- `cargo fmt`, `clippy -D warnings`, `cargo test` and `scripts/budget.sh` pass locally, and the same for
  the app with `-p deskweave-ui -p deskweave-cloth` (tests with `--profile drawn`) and for the program for the screen with `-p deskweave-media`,
  never all in one command (`--workspace`);
- the CI job `all-checks` is green; it needs every job that runs on a pull request. A skipped job
  already passed with exactly the same files (`scripts/ci_plan.py`);
- the PR body is complete, as in `.github/pull_request_template.md`: every item of "Done when" in the plan, what was **not** tried, and the numbers of the
  budget if a program changed. If the plan lists test files of TwinDesk, every case is covered or has a reason why not.

### What the author asks before that

Each question has a pull request where it mattered.

**The other side: a device, the desktop, another program**

- **Does every wait have a limit?** The other side can die without a goodbye: a computer that sleeps looks connected for up to a
  minute (#105).
- **What if it answers late, twice, never, or with nonsense?** On X11 a late answer to one copy was taken for the answer to the next
  (#182). One packet of 1 MiB took 104 MB of memory (#160).
- **Who promised that?** Go by what a desktop, a clock or a device was seen to do, and say with which version. A clock can stand at
  1970 (#181), and GNOME ends the control at a lock without saying why (#153).
- **Does it work with old files, and with an older Weave on the other side?** An older one does not know a new field: say what it
  does then (#116). The first start after an update can come during a pause (#165).

**Our side**

- **Is everything cleaned up at each early end:** cancel, error, lost connection, turned off, quit? A cancel was not told to the sender
  while the connection was away (#169).
- **Can anything on the only thread be slow:** a disk, a name lookup, another program? A file in a cloud drive can need longer than 30
  seconds until it begins (#147). What blocks that thread stops the mouse and all other devices, too.
- **Are the words true at each moment?** "Sent" stood there for an empty file that was not there (#169). Look at the pictures of the app in
  every size, light and dark: one text could not be read at one width only (#177).

**Tests**

- **Does each new test fail without the change?** Also put mistakes in on purpose. Three once went through all tests (#170).
- **Does it wait for what it wants to see,** with a limit? A short fixed sleep and then a check fails on a busy computer. One
  that measured the memory did so, too, and counts turns now (#151). When a test is red by chance, find out why and repair it (#104). To run it again is no repair.
- **Did it run?** A test that skips itself has not passed. In CI it fails when something that it needs is missing (#179, #181).

**Before and after**

- **What does it cost?** Size, wake-ups at rest and memory, measured before and after. A limit is never raised so that a change fits:
  make room first (#181).
- **How does one go back?** If a step cannot be undone, say so, and try more before it is merged (#176).

## 2. Independent review, in parallel

**Who reviews.** Take every row that applies and add up the reviewers. If in doubt, all four.

| The change touches | Reviewers |
|---|---|
| anything that handles the network, pairing, keys, clipboard, input, files from others, the control socket, file modes, limits, permissions or the policy; what is logged; `unsafe` code; a new feature | all four |
| other program code | correctness, tests |
| a dependency, thread, timer, background task or buffer | lightness, security |
| CI, build or release scripts, build profiles, the toolchain, `deny.toml` | tests, security |
| rules: this file, `AGENTS.md`, `docs/architecture.md`, `docs/protocol.md` | security |
| only tests | tests; also security if a check is removed or loosened |
| only a plan | gate 0 is its review |
| only other text | none: gates 1 and 5 are enough |

- The PR body names the rows. A reviewer or the architect may add reviewers, never remove any.
- A small preparation is reviewed together with the change it prepares, in one PR.
- **After the review, only what is new is reviewed:** the same table, applied to the commits since
  then. Merging `main` without a conflict is not a new change.

Each reviewer is a fresh agent. It gets the plan, the PR diff and this file. Each one checks one
dimension:

| Reviewer | Checks |
|---|---|
| Correctness | does the code do what the plan says, on every platform path; error paths, cancellation, races, every "release on exit" path. **And: is it simple?** Is there already a function for this? Is a fact now written in two places? Which lines can go? Does it follow the patterns in `AGENTS.md`? |
| Security | trust boundaries: certificate pinning, signature checks, size and rate limits, input from the network, secrets or clipboard or key data in logs, file permissions |
| Tests | the list of cases from TwinDesk is complete and true; each test would fail if its feature broke. **Mutation check:** break each security or safety check by hand, run the tests, and expect a failure |
| Lightness | new dependencies (`cargo tree` diff, features), threads, timers, polling, binary size, RSS, idle CPU, against `docs/architecture.md` sections 5 and 9 |

A finding states: file and line, what is wrong, and a concrete case where it fails.

## 3. Verify findings

A separate verifier checks the findings, by reproducing them or tracing the code. Findings it cannot
confirm are dropped; nits are left to the architect. This keeps fixes to real problems.

A finding that its reviewer already reproduced needs no second check, unless:
- it is a blocker, or about security or lost data;
- the reviewers disagree, or the author cannot reproduce it;
- its fix is large or changes the design;
- the architect or the owner asks for one.

## 4. Fix

- Each confirmed finding gets its own commit with the message prefix `review fix:`.
- Each fix comes with a test that fails without the fix, where a test can show it. The other questions for tests (gate 1) count, too.
- The reviewer who raised a finding re-checks its fix, and reads only the fix.
- Anything deliberately left unfixed is listed in the PR with the reason, and as a follow-up in
  the next plan.

## 5. Architect sign-off

The architect reads the whole diff, not only the findings, then posts the GitHub review as
`henilptel`. The review lists what was checked, every finding with its fix commit and test, and
what was accepted as a known limitation. The PR is squash-merged only when:
- `all-checks` is green on the final commit;
- the branch is up to date with `main`;
- every finding is fixed or listed as accepted.

A pull request from a stranger: after reading all of it, push its final commit to a branch of our
own and let CI pass there, in a new PR. Runs of a fork can leave prepared files in the cache of
their own PR.

**After the merge** `main` repeats nothing: its files have just passed in the pull request. Only when the
stored builds became old (libraries, the version of Rust, `ci.yml`, `.github/actions`) do all jobs run there, because pull
requests load those builds from `main`. Meanwhile `stored-builds.yml` deletes the old ones, because GitHub keeps
only 10 GB and else throws out some that are needed. The full run has everything that a pull request left out. Only it also has Apple silicon, Windows on ARM, the icon on macOS 15, the
newest GNOME, sway and Hyprland (`gnome-newest`, `sway-newest` and `hyprland-newest`), and real lock screens: that of GNOME, and eight of X11 (`x11-lockers`). A pull
request has GNOME 46, sway 1.9 and the newest KDE. These four run there, too, when their own scripts, `ci.yml` or the code for just these desktops have changed, or when they have not run for a week. It is started by hand for each new state of `main`, in a fork, so that it takes no machine
away from a pull request:

```sh
gh repo sync <fork> -b main
gh workflow enable ci.yml -R <fork>
gh workflow run ci.yml -R <fork> --ref main
gh workflow disable ci.yml -R <fork>   # else the next sync starts a run of its own
```

If it is red, that is repaired before anything else merges. A release needs a full run here, on its own
commit: `gh workflow run ci.yml --ref main`.

## 6. Hands-on checkpoints

CI cannot test real hardware. The owner tests on real devices at the checkpoints in the wiki
(page Workflow, "Tried by hand"). A failure there becomes a fix PR that goes through gates 1 to 5.
The owner may also hold any PR, or ask to approve one personally.

## Parallel work

- At most three lanes at once, chosen so that they touch different files. Shared hot spots are
  `daemon.rs`, `devices.rs`, `app.rs`, `control/mod.rs` and the capability lists. Merge one lane before
  another changes the same hot spot.
- Each lane has its own `task/<plan>` branch and worktree.
- **After about ten merges one pull request only tidies up:** the behaviour stays, and there are fewer lines than before.
- Before a PR merges, it is updated with `main` and CI runs again.
