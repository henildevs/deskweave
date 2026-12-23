#!/usr/bin/env python3
"""Decides which CI jobs of a pull request have something new to check.

A job that passed leaves an empty cache entry named after the job and a hash of every file it
depends on. If that entry exists, the job already passed with exactly these files and is skipped.
Everything runs when somebody starts it by hand, for pull requests from forks, after "Re-run all jobs",
and on main when a change made the stored builds old that pull requests load from there. Else a
merge repeats nothing: its files have just passed. Known limit: an entry stays valid when only the
runner or a package on it changes. The full run after each merge finds that, see docs/review.md.

Prints {"job": "name of its entry"} for the jobs to run. Test: ci_plan.py --self-test
"""
import hashlib
import json
import os
import pathlib
import re
import subprocess
import sys

# Each job, and the ends of its entry names: one for each system it runs on.
JOBS = {
    "lint": [""],
    "features": ["-x86_64-unknown-linux-gnu", "-x86_64-apple-darwin"],
    "minimal": [""],
    "window": ["-ubuntu-24.04", "-macos-26-intel"],
    "linux": [""],
    "linux-tests": [""],
    "macos-intel": [""],
    "mac-image": [""],
    "macos-tests": [""],
    "interop": [""],
    "android": [""],
}
ALL = set(JOBS)
DAEMON = ALL - {"window", "mac-image"}  # they need only the program itself
# The first match wins. A file that matches nothing concerns every job, so a new file is never missed.
RULES = [
    (r"docs/.*\.md$|[^/]*\.md$|\.gitignore$|\.github/pull_request_template\.md$", set()),
    (r"packaging/(about\.toml|copyright|icon\.png|licences\.hbs)$|LICENSE$|scripts/check-licences\.sh$", {"window", "mac-image"}),
    (r"packaging/|scripts/(package-linux|try-package)\.sh$", {"window"}),
    (r"scripts/(mac-app|try-mac-image)\.sh$", {"mac-image"}),
    (r"scripts/progress\.py$|\.github/workflows/progress\.yml$", set()),
    (r"scripts/release\.py$|\.github/workflows/release\.yml$", set()),  # `plan` always runs their test
    (r"deny\.toml$", set()),  # `deny` always runs: new advisories appear without a change here
    (r"scripts/budget\.sh$", {"minimal", "linux", "macos-intel", "mac-image", "window"}),
    (r"scripts/clipboard-desktop-test\.sh$", {"linux"}),
    (r"scripts/desktop-tests\.sh$", {"linux-tests"}),
    (r"scripts/run-tests\.sh$", {"linux-tests", "macos-tests"}),
    (r"scripts/interop-kdeconnect\.sh$", {"interop"}),
    (r"scripts/interop-android\.sh$", {"android"}),
    (r"crates/deskweave/tests/.*\.rs$", {"lint", "features", "minimal", "linux-tests", "macos-tests"}),
    (r"crates/deskweave/src/(clipboard|kvm)/macos\.rs$", {"lint", "features", "macos-intel", "macos-tests"}),
    (r"crates/deskweave/src/((clipboard|kvm)/(x11|wayland)|notify/linux|icon|dbus)\.rs$", ALL - {"macos-intel", "mac-image", "macos-tests"}),
    (r"crates/deskweave-ui/|vendor/", {"window", "mac-image"}),
    (r"crates/deskweave/src/(bin/|login\.rs$)", ALL),
    # What else changes in the daemon cannot break the image: the full run after the merge tries it.
    (r"crates/deskweave/src/", ALL - {"mac-image"}),
    (r"crates/deskweave/", DAEMON),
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


# The names of the stored builds depend on these. Pull requests can load only what main has stored.
STORED = r"(.*/)?Cargo\.(toml|lock)$|\.cargo/|rust-toolchain\.toml$|\.github/workflows/ci\.yml$|scripts/ci_plan\.py$"


def everything(env, changed):
    """Whether to run all jobs, whatever passed before. `changed`: the files that a push to main changed."""
    if env["GITHUB_RUN_ATTEMPT"] != "1":
        return True
    if env["GITHUB_EVENT_NAME"] == "pull_request":
        return env["SAME_REPO"] != "true"
    return env["GITHUB_EVENT_NAME"] != "push" or not changed or any(re.match(STORED, path) for path in changed)


def lines(*command):
    out = subprocess.run(command, capture_output=True, text=True)
    if out.returncode:  # not knowing means running everything
        print(f"{command}: {out.stderr}", file=sys.stderr)
    return out.stdout.splitlines() if out.returncode == 0 else []


def trusted(entries, ours):
    """The names of entries that main or a pull request from a branch of our own has saved. A stranger
    could save the entry of a job that never passed. `entries`: ref, tab, name."""
    return [name for ref, name in (entry.split("\t") for entry in entries) if ref in {"refs/heads/main", *ours}]


def passed_before():
    repo = f"repos/{os.environ['GITHUB_REPOSITORY']}"
    ours = lines("gh", "api", f"{repo}/pulls?state=all&sort=updated&direction=desc&per_page=100", "--jq",
                 r'.[] | select(.head.repo.full_name == env.GITHUB_REPOSITORY) | "refs/pull/\(.number)/merge"')
    return trusted(lines("gh", "api", "--paginate", f"{repo}/actions/caches?key=passed-&per_page=100", "--jq",
                         r'.actions_caches[] | "\(.ref)\t\(.key)"'), ours)


def self_test():
    # What each kind of file runs. Written out again, so that a wrong rule does not go unnoticed.
    tests = {"lint", "features", "minimal", "linux-tests", "macos-tests"}
    daemon = tests | {"linux", "macos-intel", "interop", "android"}
    on_linux = {"lint", "features", "minimal", "linux", "linux-tests", "interop", "android"}
    expected = {
        "docs/a.md": set(), "README.md": set(), "deny.toml": set(),
        "scripts/progress.py": set(), ".github/workflows/progress.yml": set(),
        "scripts/release.py": set(), ".github/workflows/release.yml": set(),
        "packaging/control": {"window"}, "LICENSE": {"window", "mac-image"},  # they are in what people install
        "packaging/icon.png": {"window", "mac-image"}, "packaging/copyright": {"window", "mac-image"},
        "packaging/about.toml": {"window", "mac-image"}, "packaging/licences.hbs": {"window", "mac-image"},
        "scripts/check-licences.sh": {"window", "mac-image"},
        "scripts/mac-app.sh": {"mac-image"}, "scripts/try-mac-image.sh": {"mac-image"},
        "scripts/package-linux.sh": {"window"}, "scripts/try-package.sh": {"window"},
        "scripts/budget.sh": {"minimal", "linux", "macos-intel", "mac-image", "window"},
        "scripts/clipboard-desktop-test.sh": {"linux"},
        "scripts/desktop-tests.sh": {"linux-tests"},
        "scripts/run-tests.sh": {"linux-tests", "macos-tests"},
        "scripts/interop-kdeconnect.sh": {"interop"},
        "scripts/interop-android.sh": {"android"},
        "crates/deskweave/tests/kvm.rs": tests,
        "crates/deskweave/tests/common/mod.rs": tests,
        "crates/deskweave/src/kvm/macos.rs": {"lint", "features", "macos-intel", "macos-tests"},
        "crates/deskweave/src/kvm/x11.rs": on_linux | {"window"},
        "crates/deskweave/src/clipboard/wayland.rs": on_linux | {"window"},
        "crates/deskweave/src/notify/linux.rs": on_linux | {"window"}, "crates/deskweave/src/notify/mod.rs": ALL - {"mac-image"},
        "crates/deskweave/src/icon.rs": on_linux | {"window"}, "crates/deskweave/src/dbus.rs": on_linux | {"window"},
        "crates/deskweave/tests/fixtures/tiny.png": daemon,  # the desktop and interop scripts use it
        "crates/deskweave/src/daemon.rs": ALL - {"mac-image"}, "crates/deskweave/src/login.rs": ALL, "crates/deskweave/src/bin/macos.rs": ALL,
        "crates/deskweave-ui/src/lib.rs": {"window", "mac-image"}, "crates/deskweave-ui/ui/app.slint": {"window", "mac-image"},
        "vendor/icu_segmenter_data/Cargo.toml": {"window", "mac-image"},
        "crates/deskweave/src/README.md": ALL - {"mac-image"}, "docs/x.rs": ALL, "something/new": ALL,
        "crates/deskweave/src/bin/x11.rs": ALL, "crates/deskweave-core/src/lib.rs": ALL,
        "rust-toolchain.toml": ALL, "Cargo.lock": ALL, ".github/workflows/ci.yml": ALL, "scripts/ci_plan.py": ALL,
    }

    def tree(path=None, line="100644 blob 2"):
        return [f"{line if p == path else '100644 blob 1'}\t{p}" for p in expected]

    first = plan(tree(), [])
    assert set(first) == ALL and len(set(first.values())) == len(ALL)
    passed = [name + end for job, name in first.items() for end in JOBS[job]]
    assert plan(tree(), passed) == {}
    for path, jobs in expected.items():
        others = [line for line in tree() if not line.endswith("\t" + path)]
        changes = {"content": tree(path), "mode": tree(path, "100755 blob 1"), "deleted": others,
                   "added": tree() + [f"100644 blob 1\t{path}2"], "renamed": others + [f"100644 blob 1\t{path}2"]}
        for change, files in changes.items():
            want = {"added": jobs_of(path + "2"), "renamed": jobs | jobs_of(path + "2")}.get(change, jobs)
            assert set(plan(files, passed)) == want, f"{path}: {change}"
    for job in ("features", "window"):
        for end in JOBS[job]:
            half = [name for name in passed if not name.endswith(end)]
            assert set(plan(tree(), half)) == {job}, "both systems must have passed"

    usual = {"GITHUB_EVENT_NAME": "pull_request", "GITHUB_RUN_ATTEMPT": "1", "SAME_REPO": "true"}
    assert not everything(usual, []) and not everything(usual, ["Cargo.lock"])
    for other in [{"GITHUB_EVENT_NAME": "workflow_dispatch"}, {"GITHUB_RUN_ATTEMPT": "2"}, {"SAME_REPO": "false"}]:
        assert everything(usual | other, ["docs/a.md"]), other
    push = usual | {"GITHUB_EVENT_NAME": "push", "SAME_REPO": "false"}
    assert not everything(push, ["crates/deskweave/src/daemon.rs", "docs/a.md"])
    for changed in ["Cargo.lock", "crates/deskweave-ui/Cargo.toml", "rust-toolchain.toml", ".github/workflows/ci.yml"]:
        assert everything(push, ["docs/a.md", changed]), changed
    assert everything(push, []), "not knowing what changed means running everything"
    assert everything(push | {"GITHUB_RUN_ATTEMPT": "2"}, ["docs/a.md"])
    known = ["refs/heads/main\ta", "refs/pull/1/merge\tb", "refs/pull/2/merge\tc", "refs/heads/other\td"]
    assert trusted(known, ["refs/pull/1/merge"]) == ["a", "b"], "2 comes from a stranger"

    # The workflow and this file must name the same jobs, or one would be skipped for ever.
    root = pathlib.Path(__file__).parent.parent
    workflow = (root / ".github/workflows/ci.yml").read_text()
    jobs = dict(re.findall(r"(?ms)^  ([\w-]+):\n(.*?)(?=^  [\w-]+:\n|\Z)", workflow.split("\njobs:\n")[1]))
    always = {"plan", "deny", "macos-arm-tests", "all-checks"}
    assert set(jobs) - always == ALL, set(jobs) ^ always ^ ALL
    for job, ends in JOBS.items():
        uses = re.findall(r"^    if: fromJSON\(needs\.plan\.outputs\.todo\)\['([\w-]+)'\]$", jobs[job], re.M)
        saves = re.findall(r"^          key: \$\{\{ fromJSON\(needs\.plan\.outputs\.todo\)\['([\w-]+)'\] \}\}", jobs[job], re.M)
        assert uses == saves == [job], job
        last = [line for line in jobs[job].splitlines() if line.strip() and not line.startswith("  #")][-1]
        assert last.startswith("          key: ${{ fromJSON("), f"{job}: a step after the one that notes the pass"
        assert ("matrix:" in jobs[job]) == (len(ends) > 1), job
        if len(ends) > 1:
            systems = re.search(r"^        (?:os|target): \[(.*)\]", jobs[job], re.M)[1].split(", ")
            assert ["-" + system for system in systems] == ends, job
    assert set(re.search(r"needs: \[(.*)\]", jobs["all-checks"])[1].split(", ")) == ALL | {"plan", "deny"}

    # Text is only text as long as no code includes it.
    for source in (root / "crates").rglob("*.rs"):
        assert not re.search(r'(include\w*!\(|#\[path)[^;]*?(\.md"|docs/)', source.read_text()), source
    print("ok")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        sys.exit()
    tree = subprocess.run(["git", "ls-tree", "-r", "HEAD"], check=True, capture_output=True, text=True)
    known = [] if everything(os.environ, lines("git", "diff", "--name-only", "HEAD^", "HEAD")) else passed_before()
    print(json.dumps(plan(tree.stdout.splitlines(), known)))
