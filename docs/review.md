# How work is reviewed

Every change passes the same seven gates, whoever wrote it. The architect plans, and coding
agents implement in parallel, each in its own git worktree. **No one reviews their own work:**
each review is done by a fresh agent that gets the plan and the diff, but not the author's
reasoning.

```mermaid
flowchart LR
    G0["0 Plan review<br/>before coding"] --> G1["1 Author checks<br/>local and CI green"] --> G2["2 Independent review<br/>four reviewers at once"]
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
- `cargo fmt`, `clippy -D warnings`, `cargo test` and `scripts/budget.sh` pass locally;
- the CI job `all-checks` is green; it needs every job that runs on a pull request. A skipped job
  already passed with exactly the same files (`scripts/ci_plan.py`);
- the PR body is complete: progress, the TwinDesk test mapping (every listed file is `ported` or
  `n/a` with a reason), budgets with numbers, and questions for the architect.

## 2. Independent review: four reviewers in parallel

Each reviewer is a fresh agent. It gets the plan, the PR diff and this file. Each one checks one
dimension:

| Reviewer | Checks |
|---|---|
| Correctness | does the code do what the plan says, on every platform path; error paths, cancellation, races, every "release on exit" path |
| Security | trust boundaries: certificate pinning, signature checks, size and rate limits, input from the network, secrets or clipboard or key data in logs, file permissions |
| Tests | the TwinDesk mapping is complete and true; each test would fail if its feature broke. **Mutation check:** break each security or safety check by hand, run the tests, and expect a failure |
| Lightness | new dependencies (`cargo tree` diff, features), threads, timers, polling, binary size, RSS, idle CPU, against `docs/architecture.md` section 5 |

A finding states: file and line, what is wrong, and a concrete case where it fails.

## 3. Verify findings

A separate verifier checks every finding, by reproducing it or tracing the code. Findings it
cannot confirm are dropped. This keeps fixes to real problems.

## 4. Fix

- Each confirmed finding gets its own commit with the message prefix `review fix:`.
- Each fix comes with a test that fails without the fix, where a test can show it.
- The reviewer who raised a finding re-checks its fix.
- Anything deliberately left unfixed is listed in the PR with the reason, and as a follow-up in
  the next plan.

## 5. Architect sign-off

The architect reads the whole diff, not only the findings, then posts the GitHub review as
`henilptel`. The review lists what was checked, every finding with its fix commit and test, and
what was accepted as a known limitation. The PR is squash-merged only when:
- `all-checks` is green on the final commit;
- the branch is up to date with `main`;
- every finding is fixed or listed as accepted.

## 6. Hands-on checkpoints

CI cannot test real hardware. The owner tests on real devices at the checkpoints in the wiki
(Testing checkpoints page). A failure there becomes a fix PR that goes through gates 1 to 5.
The owner may also hold any PR, or ask to approve one personally.

## Parallel work

- At most three lanes at once, chosen so that they touch different files. Shared hot spots are
  `daemon.rs`, `config.rs`, the control commands and the capability lists. Merge one lane before
  another changes the same hot spot.
- Each lane has its own `task/<plan>` branch and worktree.
- Before a PR merges, it is updated with `main` and CI runs again.
