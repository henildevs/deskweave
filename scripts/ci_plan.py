#!/usr/bin/env python3
"""Decides which CI jobs of a pull request have something new to check.

A job that passed leaves an empty cache entry named after the job and a hash of every file it
depends on. If that entry exists, the job already passed with exactly these files and is skipped.
Runs on main, and "Re-run all jobs", check everything.

Prints {"job": "name of its entry"} for the jobs to run. Test: ci_plan.py --self-test
"""
import hashlib
import json
import os
import re
import subprocess
import sys

# Each job, and the ends of its entry names: one for each system it runs on.
JOBS = {
    "lint": [""],
    "features": ["-ubuntu-24.04", "-macos-26-intel"],
    "minimal": [""],
    "linux": [""],
    "linux-tests": [""],
    "macos-intel": [""],
    "macos-tests": [""],
    "interop": [""],
    "android": [""],
}
ALL = set(JOBS)
# The first match wins. A file that matches nothing concerns every job, so a new file is never missed.
RULES = [
    (r"docs/|[^/]*\.md$|LICENSE$|\.gitignore$|\.github/pull_request_template\.md$", set()),
    (r"scripts/progress\.py$|\.github/workflows/progress\.yml$", set()),
    (r"deny\.toml$", set()),  # `deny` always runs: new advisories appear without a change here
    (r"scripts/budget\.sh$", {"minimal", "linux", "macos-intel"}),
    (r"scripts/clipboard-desktop-test\.sh$", {"linux"}),
    (r"scripts/desktop-tests\.sh$", {"linux-tests"}),
    (r"scripts/interop-kdeconnect\.sh$", {"interop"}),
    (r"scripts/interop-android\.sh$", {"android"}),
    (r"crates/deskweave/tests/", {"lint", "features", "minimal", "linux-tests", "macos-tests"}),
    (r"crates/deskweave/src/\w+/macos\.rs$", {"lint", "features", "macos-intel", "macos-tests"}),
    (r"crates/deskweave/src/\w+/(x11|wayland)\.rs$", ALL - {"macos-intel", "macos-tests"}),
]


def jobs_of(path):
    return next((jobs for rule, jobs in RULES if re.match(rule, path)), ALL)


def plan(files, passed):
    """`files`: lines of `git ls-tree -r` (mode, kind, hash, tab, path). `passed`: entry names."""
    todo = {}
    for job, ends in JOBS.items():
        mine = [line for line in files if job in jobs_of(line.split("\t")[1])]
        name = f"passed-{job}-{hashlib.sha256(chr(10).join(mine).encode()).hexdigest()}"
        if not all(name + end in passed for end in ends):
            todo[job] = name
    return todo


def entries(ref):
    url = f"repos/{os.environ['GITHUB_REPOSITORY']}/actions/caches?key=passed-&ref={ref}&per_page=100"
    out = subprocess.run(["gh", "api", url, "--jq", ".actions_caches[].key"], capture_output=True, text=True)
    if out.returncode:  # not knowing means running everything
        print(f"cannot list the entries: {out.stderr}", file=sys.stderr)
    return out.stdout.split() if out.returncode == 0 else []


def self_test():
    def line(path, content="1"):
        return f"100644 blob {content}\t{path}"

    paths = ["Cargo.toml", "docs/a.md", "README.md", "scripts/budget.sh", "crates/deskweave/src/kvm/x11.rs",
             "crates/deskweave/src/kvm/macos.rs", "crates/deskweave/tests/kvm.rs", "deny.toml"]
    before = [line(p) for p in paths]
    first = plan(before, [])
    assert set(first) == ALL
    passed = [name + end for job, name in first.items() for end in JOBS[job]]
    assert plan(before, passed) == {}

    def reruns(path):
        return set(plan([line(p, "2" if p == path else "1") for p in paths], passed))

    assert reruns("docs/a.md") == reruns("README.md") == set()
    assert reruns("Cargo.toml") == ALL
    assert reruns("scripts/budget.sh") == {"minimal", "linux", "macos-intel"}
    assert reruns("crates/deskweave/src/kvm/x11.rs") == ALL - {"macos-intel", "macos-tests"}
    assert "linux" not in reruns("crates/deskweave/src/kvm/macos.rs")
    assert "android" not in reruns("crates/deskweave/tests/kvm.rs")
    assert set(plan(before + [line("something/new")], passed)) == ALL, "a new file concerns every job"
    assert set(plan(before[1:], passed)) == ALL, "so does a deleted one"
    assert jobs_of("crates/deskweave/src/README.md") == ALL, "only .md files at the top are just text"
    half = [n for n in passed if not n.endswith("-macos-26-intel")]
    assert set(plan(before, half)) == {"features"}, "both systems must have passed"
    print("ok")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        sys.exit()
    tree = subprocess.run(["git", "ls-tree", "-r", "HEAD"], check=True, capture_output=True, text=True)
    full = os.environ["GITHUB_EVENT_NAME"] != "pull_request" or os.environ["GITHUB_RUN_ATTEMPT"] != "1"
    known = [] if full else entries(os.environ["GITHUB_REF"]) + entries("refs/heads/main")
    print(json.dumps(plan(tree.stdout.splitlines(), known)))
