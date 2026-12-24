#!/usr/bin/env python3
"""While the run $RUN of `ci` stores the builds of main anew, deletes the ones that it replaces. Test: stored_builds.py --self-test"""
import os
import re
import subprocess
import sys
import time


def gh(*command):
    return subprocess.run(("timeout", "60", "gh", "api", *command), capture_output=True, text=True)


def job(key):
    """The key without its hashes."""
    return re.sub(r"-[0-9a-f]{8}-[0-9a-f]{8}$", "", re.sub(r"-[0-9a-f]{64}(?=-|$)", "", key))


def outdated(entries, began):
    """`entries`: (id, key, time it was stored) of main. Only what this run has replaced: a build that an older run stored
    late does not count as newer. The `stored-` of ci_plan.py goes with the first of the builds that it promises, also if this run fails later."""
    mine = [entry for entry in entries if entry[1].startswith(("v0-rust-", "stored-"))]
    new = {job(key) for _, key, stored in mine if stored >= began}
    return [(number, key) for number, key, stored in mine
            if stored < began and (job(key) in new or new and key.startswith("stored-"))]


def tidy(repo, began):
    out = gh("--paginate", f"{repo}/actions/caches?per_page=100&ref=refs/heads/main",
             "--jq", ".actions_caches[] | [.id, .key, .created_at] | @tsv")
    if out.returncode:  # the next round asks again
        print(out.stderr, file=sys.stderr)
        return
    for number, key in outdated([line.split("\t") for line in out.stdout.splitlines()], began):
        gone = gh("-X", "DELETE", f"{repo}/actions/caches/{number}").returncode == 0
        print("deleted" if gone else "NOT deleted", key, flush=True)


def self_test():
    a, b, end = "a" * 64, "b" * 64, "-0123abcd-4567ef01"
    entries = [
        ("1", f"v0-rust-{a}-linux-Linux-x64{end}", "2026-12-24T08:00:00.5Z"),
        ("2", f"v0-rust-{b}-linux-Linux-x64-89abcdef-01234567", "2026-12-24T09:00:00.5Z"),
        ("3", f"v0-rust-{a}-linux-tests-Linux-x64{end}", "2026-12-24T07:00:00Z"),
        ("4", f"v0-rust-interop-profile-{a}-interop-Linux-x64{end}", "2026-12-24T07:00:00Z"),
        ("5", f"v0-rust-interop-profile-{a}-android-Linux-x64{end}", "2026-12-24T09:00:00Z"),
        ("6", f"passed-window-{a}-ubuntu-24.04", "2026-12-24T06:00:00Z"),
        ("7", f"passed-window-{b}-ubuntu-24.04", "2026-12-24T09:00:00Z"),
        ("8", f"stored-{a}", "2026-12-24T08:10:00Z"),
        ("9", f"stored-{b}", "2026-12-24T09:10:00Z"),
    ]
    gone = lambda began: [number for number, _ in outdated(entries, began)]
    assert gone("2026-12-24T08:30:00Z") == ["1", "8"], gone("2026-12-24T08:30:00Z")
    assert gone("2026-12-24T07:30:00Z") == [], "an older run stored `1` meanwhile"
    assert gone("2026-12-24T09:30:00Z") == [], "a run that stores nothing deletes nothing"
    failed = [number for number, _ in outdated(entries[:-1], "2026-12-24T08:30:00Z")]
    assert failed == ["1", "8"], "the run failed before it wrote its own promise"
    print("ok")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        sys.exit()
    repository, run = f"repos/{os.environ['GITHUB_REPOSITORY']}", os.environ["RUN"]
    for _ in range(100):
        # Asked before tidying: what the last job stores is seen, too.
        ended = gh(f"{repository}/actions/runs/{run}", "--jq", ".status").stdout.strip() == "completed"
        tidy(repository, os.environ["BEGAN"])
        if ended:
            break
        time.sleep(30)
