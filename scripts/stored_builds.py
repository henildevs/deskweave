#!/usr/bin/env python3
"""Deletes the stored builds of main that have a newer one of the same job, until the run of `ci` named by $RUN has ended.
Once if there is none. Test: stored_builds.py --self-test"""
import os
import re
import subprocess
import sys
import time


def gh(*command):
    return subprocess.run(("gh", "api", *command), capture_output=True, text=True, timeout=60)


def outdated(entries, before="9"):
    """`entries`: (id, key, time it was stored) of main. The key without its hashes says which job it is.
    Only what was stored `before` the run began: an older run may end later, and then its builds are not the better ones."""
    seen, old = set(), []
    for number, key, stored in sorted(entries, key=lambda entry: entry[2], reverse=True):
        if not key.startswith("v0-rust-"):
            continue
        job = re.sub(r"-[0-9a-f]{8}-[0-9a-f]{8}$", "", re.sub(r"-[0-9a-f]{64}(?=-)", "", key))
        if job in seen and stored < before:
            old.append((number, key))
        seen.add(job)
    return old


def tidy(repo, before):
    out = gh("--paginate", f"{repo}/actions/caches?per_page=100&ref=refs/heads/main",
             "--jq", ".actions_caches[] | [.id, .key, .created_at] | @tsv")
    if out.returncode:  # the next round asks again
        print(out.stderr, file=sys.stderr)
        return
    for number, key in outdated([line.split("\t") for line in out.stdout.splitlines()], before):
        gone = gh("-X", "DELETE", f"{repo}/actions/caches/{number}").returncode == 0
        print("deleted" if gone else "NOT deleted", key, flush=True)


def self_test():
    a, b, end = "a" * 64, "b" * 64, "-0123abcd-4567ef01"
    entries = [
        ("1", f"v0-rust-{a}-linux-Linux-x64{end}", "2026-12-24T08:00:00Z"),
        ("2", f"v0-rust-{b}-linux-Linux-x64-89abcdef-01234567", "2026-12-24T09:00:00Z"),
        ("3", f"v0-rust-{a}-linux-tests-Linux-x64{end}", "2026-12-24T07:00:00Z"),
        ("4", f"v0-rust-interop-profile-{a}-interop-Linux-x64{end}", "2026-12-24T07:00:00Z"),
        ("5", f"v0-rust-interop-profile-{a}-android-Linux-x64{end}", "2026-12-24T07:00:00Z"),
        ("6", f"passed-linux-{a}", "2026-12-24T06:00:00Z"),
        ("7", f"passed-linux-{b}", "2026-12-24T07:00:00Z"),
        ("8", f"Linux-X64-rust-toolchain-v2-{a}", "2026-12-20T07:00:00Z"),
    ]
    assert outdated(entries) == [("1", entries[0][1])], outdated(entries)
    assert outdated(entries[::-1]) == [("1", entries[0][1])]
    assert outdated(entries, "2026-12-24T08:30:00Z") == [("1", entries[0][1])]
    assert outdated(entries, "2026-12-24T07:30:00Z") == [], "an older run stored it meanwhile"
    print("ok")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        sys.exit()
    repository, run = f"repos/{os.environ['GITHUB_REPOSITORY']}", os.environ.get("RUN")
    began = os.environ.get("BEGAN") or "9"
    for _ in range(100):
        # Asked before tidying: what the last job stores is seen, too.
        ended = not run or gh(f"{repository}/actions/runs/{run}", "--jq", ".status").stdout.strip() == "completed"
        tidy(repository, began)
        if ended:
            break
        time.sleep(30)
