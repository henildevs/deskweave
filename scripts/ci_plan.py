#!/usr/bin/env python3
"""Decides which CI jobs of a pull request have something new to check.

A job that passed leaves an empty cache entry named after the job and a hash of every file it
depends on. If that entry exists, the job already passed with exactly these files and is skipped.
Everything runs when somebody starts it by hand, for pull requests from forks, after "Re-run all jobs",
and on main as long as it has not stored the builds that pull requests load from there. Else a
merge repeats nothing: its files have just passed. Known limit: an entry stays valid when only the
runner or a package on it changes. The full run after each merge finds that, see docs/review.md.

Prints todo={"job": "name of its entry"} for the jobs to run, and stored=<name>, see `stored`. Test: ci_plan.py --self-test
"""
import hashlib
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile

# Each job, and the ends of its entry names: one for each system it runs on.
JOBS = {
    "lint": [""],
    "features": ["-x86_64-unknown-linux-gnu", "-x86_64-apple-darwin"],
    "minimal": [""],
    "app": [""],
    "app-mac": [""],  # the same job, on a Mac
    "linux": [""],
    "linux-tests": [""],
    "macos-intel": [""],
    "mac-image": [""],
    "macos-tests": [""],
    "mac-media": [""],
    "gnome": [""],
    "gnome-newest": [""],
    "sway-newest": [""],
    "hyprland-newest": [""],
    "x11-lockers": [""],
    "interop": [""],
    "android": [""],
    "windows": [""],
    "windows-tests": [""],
    "windows-app": [""],
}
# They use what another job builds. A pull request has them only when their own scripts or the code for just these desktops have changed.
NEWEST = {"gnome-newest": "gnome", "sway-newest": "linux-tests", "hyprland-newest": "linux-tests", "x11-lockers": "linux-tests"}
BRINGS = NEWEST | {"app-mac": "app"}
ALL = set(JOBS) - set(BRINGS)
WINDOWS = {"windows", "windows-tests", "windows-app"}
SERVICE = ALL - {"mac-media"}  # what else changes there cannot break the program that films
DAEMON = SERVICE - {"app", "windows-app", "mac-image", "gnome"}  # they need only the program itself
# The first match wins. A file that matches nothing concerns every job, so a new file is never missed.
RULES = [
    (r"docs/images/readme/window-(light|dark)\.png$", {"app"}),  # the Linux packages name them
    (r"docs/.*\.md$|docs/images/.*\.(svg|png)$|[^/]*\.md$|\.gitignore$|\.github/pull_request_template\.md$", set()),
    (r"packaging/(icon-mac\.png$|mac-image/)", {"mac-image"}),
    (r"packaging/(about\.toml|copyright|licences\.hbs)$|LICENSE$|scripts/check-licences\.sh$", {"app", "mac-image", "windows-app"}),
    (r"packaging/windows(\.nsi$|-installer/)|scripts/(windows-installer|try-windows)\.ps1$", {"windows-app"}),
    (r"packaging/windows", WINDOWS),
    (r"packaging/icon-48\.bin$", {"linux-tests"}),  # in the view, for X11
    (r"packaging/|scripts/(package-linux|try-package)\.sh$", {"app"}),
    (r"scripts/(mac-app|try-mac-image)\.sh$", {"mac-image"}),
    (r"scripts/(progress|stored_builds)\.py$|\.github/workflows/(progress|stored-builds)\.yml$", set()),
    (r"scripts/(names|release)\.py$|\.github/workflows/release\.yml$", set()),  # `plan` always runs them
    (r"\.github/workflows/ci\.yml$|scripts/ci_plan\.py$", set(JOBS)),
    (r"deny\.toml$", set()),  # `deny` always runs: new advisories appear without a change here
    (r"scripts/(budget\.sh|no-search\.py)$", {"minimal", "linux", "macos-intel", "mac-image", "app"}),
    (r"scripts/shipped\.py$", {"minimal", "linux", "macos-intel", "mac-image", "mac-media", "app", "windows", "windows-app"}),
    (r"scripts/clipboard-desktop-test\.sh$", {"linux"}),
    (r"scripts/desktop-tests\.sh$", {"linux-tests", "sway-newest"}),
    (r"scripts/run-tests\.sh$", {"linux-tests", "macos-tests"}),
    (r"scripts/apt-cached\.sh$", {"linux", "linux-tests", "interop", "app"}),
    (r"scripts/fetch\.sh$", {"macos-intel", "mac-image", "macos-tests", "mac-media", "app"}),
    (r"scripts/interop-kdeconnect\.sh$", {"interop"}),
    (r"scripts/interop-android\.sh$", {"android"}),
    (r"scripts/interop-common\.sh$", {"interop", "android"}),
    (r"scripts/kde-(desktop|screen)-test\.(sh|py)$", {"gnome"}),  # this job tries KDE, too
    (r"scripts/(gnome-(desktop|screen)-test\.(sh|py)|(desktop|screen|look)_test\.py)$", {"gnome", "gnome-newest"}),
    (r"scripts/fedora\.sh$", {"gnome", "gnome-newest", "sway-newest", "hyprland-newest"}),
    (r"scripts/hyprland-tests\.sh$", {"hyprland-newest"}),
    (r"scripts/newest-desktops\.sh$", {"gnome-newest", "sway-newest"}),
    (r"scripts/x11-lockers\.sh$", {"x11-lockers"}),
    (r"scripts/budget\.ps1$", {"windows", "windows-app"}),
    (r"scripts/windows-tests\.ps1$", {"windows-tests"}),
    # `windows` looks at their format, too.
    (r"crates/deskweave/src/((clipboard|files|kvm)/)?windows[^/]*\.rs$|crates/deskweave-core/src/pipe\.rs$", WINDOWS),
    (r"crates/deskweave/tests/((clipboard|kvm)/)?windows[^/]*\.rs$|crates/deskweave-core/tests/pipe\.rs$", WINDOWS - {"windows-app"}),
    (r"crates/deskweave-ui/src/windows[^/]*\.rs$", {"windows-app"}),
    (r"crates/deskweave/src/clipboard/dib\.rs$", WINDOWS | {"linux-tests"}),  # only Windows uses it
    (r"crates/deskweave/tests/kvm_capture\.rs$", {"lint", "features", "minimal", "linux-tests", "macos-tests", "x11-lockers"}),
    (r"crates/deskweave/src/mac_(icon|session)\.rs$", {"lint", "features", "linux-tests", "macos-intel", "macos-tests"}),
    # Only the finished image shows whether macOS takes the icon for the app.
    (r"crates/deskweave/src/(mac_panel|bin/deskweave-icon)\.rs$", {"lint", "features", "macos-intel", "macos-tests", "mac-image"}),
    (r"crates/deskweave/tests/(common/)?mac_\w+\.rs$", {"lint", "features", "macos-tests"}),
    # The tests of the window use this helper, too.
    (r"crates/deskweave/tests/common/put_program\.rs$", {"lint", "features", "minimal", "linux-tests", "macos-tests", "app"} | WINDOWS),
    (r"crates/deskweave/tests/(kvm|common)/sway\.rs$", {"lint", "features", "minimal", "linux-tests", "macos-tests", "sway-newest", "hyprland-newest"} | WINDOWS - {"windows-app"}),
    (r"crates/deskweave/tests/.*\.rs$", {"lint", "features", "minimal", "linux-tests", "macos-tests"} | WINDOWS - {"windows-app"}),
    (r"crates/deskweave/src/clipboard/macos\.rs$", {"lint", "features", "macos-intel", "macos-tests"}),
    # The real app asks for the permission there.
    (r"crates/deskweave/src/kvm/macos\.rs$", {"lint", "features", "macos-intel", "macos-tests", "app"}),
    (r"crates/deskweave/src/kvm/(x11|wayland)\.rs$", SERVICE - {"macos-intel", "mac-image", "macos-tests"} - WINDOWS),
    (r"crates/deskweave-core/src/(bus|dbus|dbus_thread|portal)\.rs$", SERVICE - {"macos-intel", "mac-image", "macos-tests"} - WINDOWS | {"gnome-newest"}),
    (r"crates/deskweave/src/(clipboard/(x11|wayland)|notify/linux|icon)\.rs$", SERVICE - {"macos-intel", "mac-image", "macos-tests", "gnome"} - WINDOWS),
    (r"crates/deskweave-media/src/capture/x11\.rs$", {"lint", "app", "linux-tests", "minimal", "x11-lockers"}),  # `app` films with it
    (r"crates/deskweave-media/src/capture/x11", {"lint", "linux-tests", "minimal", "x11-lockers"}),
    (r"crates/deskweave-media/src/capture/wayland", {"lint", "linux-tests", "minimal", "sway-newest", "hyprland-newest"}),
    (r"crates/deskweave-media/src/capture/(portal|pipewire|pod|ring)", {"lint", "linux-tests", "minimal", "gnome", "gnome-newest", "sway-newest"}),
    # What all of them share.
    (r"crates/deskweave-media/src/capture/memory\.rs$", {"lint", "app", "linux-tests", "minimal", "x11-lockers", "gnome", "gnome-newest", "sway-newest", "hyprland-newest"}),
    (r"crates/deskweave-media/src/capture\.rs$", {"lint", "app", "linux-tests", "features", "minimal", "mac-media", "windows", "x11-lockers", "gnome", "gnome-newest", "sway-newest", "hyprland-newest"}),
    (r"crates/deskweave-media/examples/capture\.rs$", {"lint", "linux-tests", "gnome", "gnome-newest"}),
    # `windows` looks at their format, too.
    (r"crates/deskweave-media/src/capture/windows", {"windows"}),
    (r"crates/deskweave-media/src/capture/macos", {"lint", "features", "mac-media"}),
    # `app` starts it together with the real app, but only on Linux.
    (r"crates/deskweave-media/", {"lint", "app", "linux-tests", "gnome", "features", "minimal", "mac-media", "windows"}),
    (r"crates/deskweave-(ui|cloth)/|vendor/", {"app", "windows-app", "mac-image"}),
    (r"crates/deskweave/(Cargo\.toml|build\.rs)$", ALL),
    (r"crates/deskweave/src/(bin/|login\.rs$)", SERVICE),
    # What else changes in the daemon cannot break the image: the full run after the merge tries it.
    # Only sway, labwc and their like use these. A newer one can behave otherwise than the one of `linux-tests`.
    (r"crates/deskweave/src/kvm/(edge_strips|hyprland_lock|virtual_input|wire)\.rs$", SERVICE - {"mac-image"} | {"sway-newest", "hyprland-newest"}),
    (r"crates/deskweave/src/kvm/(edge_portal|macos|mac_drag|wayland|x)", SERVICE - {"mac-image"} - WINDOWS),
    (r"crates/deskweave/src/kvm/", SERVICE - {"mac-image"}),
    # `look_test.py` tries it there with two real services.
    (r"crates/deskweave/src/screen/", ALL - {"mac-image"}),
    (r"crates/deskweave/src/", SERVICE - {"mac-image", "gnome"}),
    (r"crates/deskweave/", DAEMON),
]


def jobs_of(path):
    jobs = next((jobs for rule, jobs in RULES if re.match(rule, path)), ALL)
    return jobs | {"app-mac"} if "app" in jobs and not path.startswith("crates/deskweave-media/") else jobs


def plan(files, passed):
    """`files`: lines of `git ls-tree -r` (mode, kind, hash, tab, path). `passed`: entry names."""
    todo, names = {}, {}
    for job, ends in JOBS.items():
        mine = [line for line in files if job in jobs_of(line.split("\t")[1])]
        name = names[job] = f"passed-{job}-{hashlib.sha256(chr(10).join(mine).encode()).hexdigest()}"
        if not all(name + end in passed for end in ends):
            todo[job] = name
    for job, builder in BRINGS.items():
        if job in todo:
            todo[builder] = names[builder]
    return todo


# The names of the stored builds depend on these. Pull requests can load only what main has stored.
STORED = r"(.*/)?Cargo\.(toml|lock)$|\.cargo/|rust-toolchain\.toml$|\.github/(workflows/ci\.yml$|actions/)|scripts/ci_plan\.py$"


def stored(files):
    """The name of the entry that says: main has built everything with these files. `all-checks` saves it.
    Nobody loads it, so GitHub forgets it after a week. Then everything is built and stored anew."""
    mine = [line for line in files if re.match(STORED, line.split("\t")[1])]
    return f"stored-{hashlib.sha256(chr(10).join(mine).encode()).hexdigest()}"


def rows(*command):
    """Each line of the output is JSON: a stranger chooses names, and they may hold line breaks."""
    out = subprocess.run(command, capture_output=True, text=True)
    if out.returncode:  # not knowing means running everything
        print(f"{command}: {out.stderr}", file=sys.stderr)
        return []
    return [json.loads(line) for line in out.stdout.split("\n") if line]  # splitlines() knows more line ends


def passed_before(env, files):
    """The entries that count. Those of a stranger's pull request do not: they could be of a job that never passed."""
    if env["GITHUB_RUN_ATTEMPT"] != "1" or (env["GITHUB_EVENT_NAME"], env["SAME_REPO"]) not in (("pull_request", "true"), ("push", "false")):
        return []
    repo = f"repos/{env['GITHUB_REPOSITORY']}"
    caches = f"{repo}/actions/caches?per_page=100&key="
    asked = ".actions_caches[] | [.ref, .key]"
    if env["GITHUB_EVENT_NAME"] == "push" and ["refs/heads/main", stored(files)] not in rows("gh", "api", "--paginate", caches + "stored-", "--jq", asked):
        return []
    pulls = rows("gh", "api", f"{repo}/pulls?state=all&sort=updated&direction=desc&per_page=100", "--jq",
                 ".[] | [.number, .head.repo.full_name]")
    ours = {"refs/heads/main"} | {f"refs/pull/{number}/merge" for number, name in pulls if name == env["GITHUB_REPOSITORY"]}
    return [name for ref, name in rows("gh", "api", "--paginate", caches + "passed-", "--jq", asked) if ref in ours]


def self_test():
    # What each kind of file runs. Written out again, so that a wrong rule does not go unnoticed.
    tests = {"lint", "features", "minimal", "linux-tests", "macos-tests"}
    daemon = tests | {"windows", "windows-tests", "linux", "macos-intel", "interop", "android"}
    other_ends = daemon - WINDOWS | {"app"}  # for what Windows does not have yet
    on_linux = {"lint", "features", "minimal", "linux", "linux-tests", "interop", "android"}
    expected = {
        "docs/a.md": set(), "docs/images/readme/a.svg": set(), "docs/images/a.png": set(), "docs/images/readme/window-dark.png": {"app"}, "docs/images/a.svg.rs": ALL, "README.md": set(), "deny.toml": set(),
        "scripts/progress.py": set(), ".github/workflows/progress.yml": set(),
        "scripts/stored_builds.py": set(), ".github/workflows/stored-builds.yml": set(),
        "scripts/release.py": set(), ".github/workflows/release.yml": set(),
        "packaging/control": {"app"}, "LICENSE": {"app", "mac-image", "windows-app"},  # they are in what people install
        "packaging/icon-48.bin": {"linux-tests"}, "packaging/icon.png": {"app"}, "packaging/icon-mac.png": {"mac-image"}, "packaging/mac-image/layout.py": {"mac-image"}, "packaging/copyright": {"app", "mac-image", "windows-app"},
        "packaging/about.toml": {"app", "mac-image", "windows-app"}, "packaging/licences.hbs": {"app", "mac-image", "windows-app"},
        "scripts/check-licences.sh": {"app", "mac-image", "windows-app"},
        "packaging/windows.nsi": {"windows-app"}, "packaging/windows-installer/light.png": {"windows-app"},
        "scripts/windows-installer.ps1": {"windows-app"}, "scripts/try-windows.ps1": {"windows-app"},
        "scripts/mac-app.sh": {"mac-image"}, "scripts/try-mac-image.sh": {"mac-image"},
        "scripts/package-linux.sh": {"app"}, "scripts/try-package.sh": {"app"},
        "scripts/budget.sh": {"minimal", "linux", "macos-intel", "mac-image", "app"},
        "scripts/clipboard-desktop-test.sh": {"linux"}, "scripts/no-search.py": {"minimal", "linux", "macos-intel", "mac-image", "app"},
        "scripts/shipped.py": {"minimal", "linux", "macos-intel", "mac-image", "mac-media", "app", "windows", "windows-app"},
        "scripts/desktop-tests.sh": {"linux-tests", "sway-newest"},
        "scripts/run-tests.sh": {"linux-tests", "macos-tests"},
        "scripts/interop-kdeconnect.sh": {"interop"},
        "scripts/interop-android.sh": {"android"}, "scripts/apt-cached.sh": {"linux", "linux-tests", "interop", "app"},
        "scripts/interop-common.sh": {"interop", "android"},
        "scripts/gnome-desktop-test.sh": {"gnome", "gnome-newest"}, "scripts/gnome-desktop-test.py": {"gnome", "gnome-newest"},
        "scripts/kde-desktop-test.sh": {"gnome"}, "scripts/kde-desktop-test.py": {"gnome"}, "scripts/desktop_test.py": {"gnome", "gnome-newest"},
        "scripts/fedora.sh": {"gnome", "gnome-newest", "linux-tests", "sway-newest", "hyprland-newest"},
        "scripts/hyprland-tests.sh": {"linux-tests", "hyprland-newest"},
        "scripts/newest-desktops.sh": {"gnome", "gnome-newest", "linux-tests", "sway-newest"},
        "scripts/x11-lockers.sh": {"linux-tests", "x11-lockers"},
        "scripts/budget.ps1": {"windows", "windows-app"}, "scripts/windows-tests.ps1": {"windows-tests"},
        "crates/deskweave/src/windows_pipe.rs": WINDOWS, "crates/deskweave/tests/windows.rs": {"windows", "windows-tests"},
        "crates/deskweave-core/src/pipe.rs": WINDOWS, "crates/deskweave-core/tests/pipe.rs": {"windows", "windows-tests"},
        "crates/deskweave-cloth/src/lib.rs": {"app", "windows-app", "mac-image"},
        "crates/deskweave-ui/src/windows_shell.rs": {"windows-app"}, "packaging/windows.rs": WINDOWS, "packaging/windows.ico": WINDOWS,
        "crates/deskweave/src/kvm/wayland_held.rs": other_ends | {"gnome"}, "crates/deskweave/src/kvm/crossing.rs": SERVICE - {"mac-image"},
        "crates/deskweave/src/kvm/mac_core.rs": SERVICE - {"mac-image"}, "crates/deskweave/src/kvm/mac_drag.rs": other_ends | {"gnome"},
        "crates/deskweave/src/kvm/edge_strips.rs": SERVICE - {"mac-image"} | {"sway-newest", "hyprland-newest"}, "crates/deskweave/src/kvm/virtual_input.rs": SERVICE - {"mac-image"} | {"sway-newest", "hyprland-newest"},
        "crates/deskweave/src/kvm/wire.rs": SERVICE - {"mac-image"} | {"sway-newest", "hyprland-newest"}, "crates/deskweave/src/kvm/hyprland_lock.rs": SERVICE - {"mac-image"} | {"sway-newest", "hyprland-newest"},
        "crates/deskweave/tests/kvm/sway.rs": tests | {"windows", "windows-tests", "sway-newest", "hyprland-newest"}, "crates/deskweave/tests/common/sway.rs": tests | {"windows", "windows-tests", "sway-newest", "hyprland-newest"},
        "crates/deskweave/src/kvm/windows_keys.rs": WINDOWS, "crates/deskweave/tests/kvm/windows.rs": {"windows", "windows-tests"},
        "crates/deskweave/src/files/mod.rs": SERVICE - {"mac-image", "gnome"}, "crates/deskweave/src/files/windows.rs": WINDOWS, "crates/deskweave/src/clipboard/mod.rs": SERVICE - {"mac-image", "gnome"},
        "crates/deskweave/src/clipboard/windows.rs": WINDOWS, "crates/deskweave/src/clipboard/dib.rs": WINDOWS | {"linux-tests"},
        "crates/deskweave/tests/clipboard.rs": tests | {"windows", "windows-tests"}, "crates/deskweave/tests/clipboard/windows.rs": {"windows", "windows-tests"},
        "crates/deskweave/tests/kvm.rs": tests | {"windows", "windows-tests"}, "crates/deskweave/tests/files.rs": tests | {"windows", "windows-tests"},
        "crates/deskweave/tests/kvm_capture.rs": tests | {"x11-lockers"},
        "crates/deskweave/tests/common/put_program.rs": tests | {"app"} | WINDOWS,
        "crates/deskweave/tests/common/mod.rs": tests | {"windows", "windows-tests"}, "crates/deskweave/tests/pairing.rs": tests | {"windows", "windows-tests"},
        "crates/deskweave/src/kvm/macos.rs": {"lint", "features", "macos-intel", "macos-tests", "app"},
        "crates/deskweave/src/kvm/x11.rs": on_linux | {"app", "gnome"}, "crates/deskweave/src/kvm/wayland.rs": on_linux | {"app", "gnome"},
        "crates/deskweave/src/clipboard/wayland.rs": on_linux | {"app"},
        "crates/deskweave/src/notify/linux.rs": on_linux | {"app"}, "crates/deskweave/src/notify/mod.rs": SERVICE - {"mac-image", "gnome"},
        "crates/deskweave/src/mac_icon.rs": {"lint", "features", "linux-tests", "macos-intel", "macos-tests"},
        "crates/deskweave/src/mac_panel.rs": {"lint", "features", "macos-intel", "macos-tests", "mac-image"},
        "crates/deskweave/src/bin/deskweave-icon.rs": {"lint", "features", "macos-intel", "macos-tests", "mac-image"},
        "crates/deskweave/tests/mac_icon.rs": {"lint", "features", "macos-tests"}, "crates/deskweave/tests/common/mac_bar.rs": {"lint", "features", "macos-tests"},
        "crates/deskweave/src/icon.rs": on_linux | {"app"}, "crates/deskweave-core/src/dbus.rs": on_linux | {"app", "gnome", "gnome-newest"},
        "crates/deskweave-core/src/portal.rs": on_linux | {"app", "gnome", "gnome-newest"},
        "crates/deskweave-core/src/bus.rs": on_linux | {"app", "gnome", "gnome-newest"},
        "crates/deskweave-core/src/dbus_thread.rs": on_linux | {"app", "gnome", "gnome-newest"},
        "crates/deskweave-media/src/capture.rs": {"lint", "app", "linux-tests", "features", "minimal", "mac-media", "windows", "x11-lockers", "gnome", "gnome-newest", "sway-newest", "hyprland-newest"},
        "crates/deskweave-media/src/capture/memory.rs": {"lint", "app", "linux-tests", "minimal", "x11-lockers", "gnome", "gnome-newest", "sway-newest", "hyprland-newest"},
        "crates/deskweave-media/examples/capture.rs": {"lint", "linux-tests", "gnome", "gnome-newest"},
        "crates/deskweave/tests/fixtures/tiny.png": daemon,  # the desktop and interop scripts use it
        "crates/deskweave/src/daemon.rs": SERVICE - {"mac-image", "gnome"}, "crates/deskweave/src/login.rs": SERVICE, "crates/deskweave/src/bin/macos.rs": SERVICE,
        "crates/deskweave-media/src/capture/x11.rs": {"lint", "app", "linux-tests", "minimal", "x11-lockers"},
        "crates/deskweave-media/src/capture/x11/tests.rs": {"lint", "linux-tests", "minimal", "x11-lockers"},
        "crates/deskweave-media/src/capture/wayland.rs": {"lint", "linux-tests", "minimal", "sway-newest", "hyprland-newest"},
        "crates/deskweave/src/screen/start.rs": ALL - {"mac-image"},
        "crates/deskweave-media/src/capture/macos.rs": {"lint", "features", "mac-media"},
        "crates/deskweave-media/src/capture/macos/canvas.m": {"lint", "features", "mac-media"},
        "crates/deskweave-media/src/capture/portal/tests.rs": {"lint", "linux-tests", "minimal", "gnome", "gnome-newest", "sway-newest"}, "scripts/kde-screen-test.py": {"gnome"}, "scripts/look_test.py": {"gnome", "gnome-newest"},
        "scripts/gnome-screen-test.py": {"gnome", "gnome-newest"}, "scripts/screen_test.py": {"gnome", "gnome-newest"},
        "crates/deskweave-media/src/capture/windows.rs": {"windows"}, "crates/deskweave-media/src/capture/windows/watch.rs": {"windows"},
        "crates/deskweave-media/src/way.rs": {"lint", "app", "linux-tests", "gnome", "features", "minimal", "mac-media", "windows"},
        "crates/deskweave-ui/src/lib.rs": {"app", "windows-app", "mac-image"},
        "crates/deskweave-ui/ui/app.slint": {"app", "windows-app", "mac-image"},
        "vendor/icu_segmenter_data/Cargo.toml": {"app", "windows-app", "mac-image"},
        "vendor/i-slint-backend-winit/lib.rs": {"app", "windows-app", "mac-image"},
        "crates/deskweave/src/screen/mod.rs": ALL - {"mac-image"},
        "crates/deskweave/src/README.md": SERVICE - {"mac-image", "gnome"}, "docs/x.rs": ALL, "something/new": ALL,
        "crates/deskweave/src/bin/x11.rs": SERVICE, "crates/deskweave-core/src/lib.rs": ALL,
        "rust-toolchain.toml": ALL, "Cargo.lock": ALL, "crates/deskweave/Cargo.toml": ALL, "crates/deskweave/build.rs": ALL, ".github/actions/rust/action.yml": ALL, ".github/workflows/ci.yml": set(JOBS), "scripts/ci_plan.py": set(JOBS),
    }

    expected = {path: jobs | {"app-mac"} if "app" in jobs and "deskweave-media" not in path else jobs for path, jobs in expected.items()}

    def tree(path=None, line="100644 blob 2"):
        return [f"{line if p == path else '100644 blob 1'}\t{p}" for p in expected]

    first = plan(tree(), [])
    assert set(first) == set(JOBS) and len(set(first.values())) == len(JOBS)
    passed = [name + end for job, name in first.items() for end in JOBS[job]]
    assert plan(tree(), passed) == {}
    for path, jobs in expected.items():
        others = [line for line in tree() if not line.endswith("\t" + path)]
        changes = {"content": tree(path), "mode": tree(path, "100755 blob 1"), "deleted": others,
                   "added": tree() + [f"100644 blob 1\t{path}2"], "renamed": others + [f"100644 blob 1\t{path}2"]}
        for change, files in changes.items():
            want = {"added": jobs_of(path + "2"), "renamed": jobs | jobs_of(path + "2")}.get(change, jobs)
            assert set(plan(files, passed)) == want, f"{path}: {change}"
    for end in JOBS["features"]:
        half = [name for name in passed if not name.endswith(end)]
        assert set(plan(tree(), half)) == {"features"}, "both systems must have passed"
    for job, builder in BRINGS.items():
        assert set(plan(tree(), [name for name in passed if f"-{job}-" not in name])) == {job, builder}, "it needs what that job builds"

    # Whose entries count, with a made-up GitHub.
    with tempfile.TemporaryDirectory() as folder:
        gh = pathlib.Path(folder, "gh")
        gh.write_text('#!/bin/sh\nfor url; do case "$url" in repos/*) break;; esac; done\n'
                      'for last; do :; done\n[ ! -e "$0.fails" ] || { cat "$0.pulls"; exit 1; }\n'
                      'case "$url" in *pulls*) f=pulls;; *key=stored-*) f=stored;; *key=passed-*) f=passed;; esac\njq -c "$last" "$0.$f"\n')
        gh.chmod(0o755)
        path, os.environ["PATH"] = os.environ["PATH"], f"{folder}:{os.environ['PATH']}"
        own, other = {"repo": {"full_name": "o/r"}}, {"repo": {"full_name": "x/r"}}
        pulls = [{"number": 1, "head": own}, {"number": 2, "head": other}, {"number": 3, "head": {"repo": None}}]
        names = [("refs/heads/main", "a"), ("refs/pull/1/merge", "b"), ("refs/pull/2/merge", "c"), ("refs/pull/3/merge", "d"),
                 ("refs/heads/x", "e"), ("refs/pull/2/merge", "f\nrefs/heads/main\tg"), ("refs/pull/2/merge", 'h\n["refs/heads/main","i"]\tj'),
                 ("refs/pull/2/merge", "k\u0085\u2028l")]

        def github(**files):
            for name, content in files.items():
                pathlib.Path(folder, f"gh.{name}").write_text(json.dumps(content))

        def caches(entries):
            return {"actions_caches": [{"ref": ref, "key": key} for ref, key in entries]}

        github(pulls=pulls, passed=caches(names), stored=caches([("refs/pull/1/merge", stored(tree()))]))
        pull = {"GITHUB_EVENT_NAME": "pull_request", "GITHUB_RUN_ATTEMPT": "1", "SAME_REPO": "true", "GITHUB_REPOSITORY": "o/r"}
        push = pull | {"GITHUB_EVENT_NAME": "push", "SAME_REPO": "false"}
        assert passed_before(pull, tree()) == ["a", "b"]
        for other in [{"GITHUB_EVENT_NAME": "workflow_dispatch", "SAME_REPO": "false"}, {"GITHUB_RUN_ATTEMPT": "2"}, {"SAME_REPO": "false"}]:
            assert passed_before(pull | other, tree()) == [], other
        assert passed_before(push, tree()) == [], "main has not stored its builds, only a pull request says so"
        github(stored=caches([("refs/heads/main", stored(tree()))]))
        assert passed_before(push, tree()) == ["a", "b"] == passed_before(push, tree("crates/deskweave/src/daemon.rs"))
        assert passed_before(push | {"GITHUB_RUN_ATTEMPT": "2"}, tree()) == []
        for changed in ["Cargo.lock", "crates/deskweave/Cargo.toml", "rust-toolchain.toml", ".github/workflows/ci.yml", ".github/actions/rust/action.yml", "scripts/ci_plan.py"]:
            assert passed_before(push, tree(changed)) == [], changed
        pathlib.Path(folder, "gh.fails").touch()
        assert passed_before(pull, tree()) == []
        os.environ["PATH"] = path

    # The workflow and this file must name the same jobs, or one would be skipped for ever.
    root = pathlib.Path(__file__).parent.parent
    workflow = (root / ".github/workflows/ci.yml").read_text()
    jobs = dict(re.findall(r"(?ms)^  ([\w-]+):\n(.*?)(?=^  [\w-]+:\n|\Z)", workflow.split("\njobs:\n")[1]))
    always = {"plan", "deny", "macos-arm-tests", "macos-15-icon", "windows-arm-tests", "all-checks"}
    of_ci = set(JOBS) - {"app-mac"}
    assert set(jobs) - always == of_ci, set(jobs) ^ always ^ of_ci
    # A Mac works on `app` only when the plan says so, and notes that by itself.
    assert """os: ${{ fromJSON(fromJSON(needs.plan.outputs.todo)['app-mac'] && '["ubuntu-24.04", "macos-26-intel"]' || '["ubuntu-24.04"]') }}""" in jobs["app"]
    names = {"app": "runner.os == 'Linux' && 'app' || 'app-mac'"}
    for job, ends in ((job, JOBS[job]) for job in of_ci):
        uses = re.findall(r"^    if: fromJSON\(needs\.plan\.outputs\.todo\)\['([\w-]+)'\]$", jobs[job], re.M)
        saves = re.findall(r"^          key: \$\{\{ fromJSON\(needs\.plan\.outputs\.todo\)\[(.+)\] \}\}", jobs[job], re.M)
        assert uses == [job] and saves == [names.get(job, f"'{job}'")], job
        last = [line for line in jobs[job].splitlines() if line.strip() and not line.startswith("  #")][-1]
        assert last.startswith("          key: ${{ fromJSON("), f"{job}: a step after the one that notes the pass"
        assert ("matrix:" in jobs[job]) == (len(ends) > 1 or job == "app"), job
        if len(ends) > 1:
            systems = re.search(r"^        (?:os|target): \[(.*)\]", jobs[job], re.M)[1].split(", ")
            assert ["-" + system for system in systems] == ends, job
    assert set(re.search(r"needs: \[(.*)\]", jobs["all-checks"])[1].split(", ")) == of_ci | {"plan", "deny"}
    # A feature that comes to Windows must also start the Windows jobs.
    on_windows = re.search(r"^  WINDOWS_FEATURES: (.*)$", workflow, re.M)[1].split(",")
    assert {"mdns", "notifications", "icon"} <= set(on_windows)
    assert all("scripts/budget.ps1" in jobs[job] for job in ("windows", "windows-app")) and "scripts/windows-tests.ps1" in jobs["windows-tests"]
    for feature in ("clipboard", "files", "kvm"):
        for path in (f"crates/deskweave/src/{feature}/mod.rs", f"crates/deskweave/tests/{feature}.rs"):
            assert jobs_of(path).isdisjoint(WINDOWS) != (feature in on_windows), path

    # What would let a job count that never passed. The one `|| true` starts a service that may run already.
    assert "SAME_REPO: ${{ github.event.pull_request.head.repo.full_name == github.repository }}\n" in jobs["plan"]
    actions = "".join(path.read_text() for path in [*(root / ".github/actions").rglob("*.yml"), root / "scripts/apt-cached.sh"])
    assert "continue-on-error" not in workflow + actions and "always()" not in actions and "|| true" not in actions
    assert workflow.count("|| true") == 1 == workflow.count("always()")
    assert "    if: always()\n" in jobs["all-checks"]
    assert all("    if: github.event_name == 'workflow_dispatch'\n" in jobs[job] for job in ("macos-arm-tests", "macos-15-icon", "windows-arm-tests"))
    assert all(f'wait "${name}" || failed=1\n' in jobs["mac-image"] for name in ["daemon", "licences"])
    assert '          exit "$failed"\n' in jobs["mac-image"]
    # A Mac that locks its screen: always, and last, as nothing unlocks it again.
    lock = "      - run: DESKWEAVE_TEST_LOCK=macos cargo test --test kvm --locked when_a_mac_locks -- --nocapture\n      - uses: actions/cache/save@"
    assert lock in jobs["macos-tests"]
    assert "fn the_pointer_comes_home_when_a_mac_locks()" in (root / "crates/deskweave/tests/kvm.rs").read_text()
    for job, builder in NEWEST.items():
        assert f"    needs: [plan, {builder}]\n" in jobs[job]
    main = "      - if: github.ref == 'refs/heads/main'\n        "
    assert jobs["all-checks"].index("jq -e") < jobs["all-checks"].index("touch stored")
    assert f"{main}run: touch stored\n{main}uses: actions/cache/save@" in jobs["all-checks"]
    assert jobs["all-checks"].rstrip().endswith("path: stored\n          key: ${{ needs.plan.outputs.stored }}")
    question = re.search(r"jq -e '(.*?)' <<<", jobs["all-checks"], re.S)[1]
    for change, good in [({}, True), ({"lint": "skipped"}, True), ({"mac-image": "skipped"}, False), ({"lint": "failure"}, False),
                         ({"mac-image": "cancelled"}, False), ({"gnome-newest": "skipped"}, False), ({"plan": "skipped"}, False), ({"deny": "skipped"}, False)]:
        needs = {job: {"result": change.get(job, "success"), "outputs": {}} for job in set(JOBS) | {"plan", "deny"}}
        needs["plan"]["outputs"]["todo"] = '{"mac-image": "x", "gnome-newest": "x"}'
        answer = subprocess.run(["jq", "-e", question], input=json.dumps(needs), capture_output=True, text=True)
        assert (answer.returncode == 0) == good, change

    # Text is only text as long as no code includes it.
    for source in (root / "crates").rglob("*.rs"):
        assert not re.search(r'(include\w*!\(|#\[path)[^;]*?(\.md"|docs/)', source.read_text()), source
    # The same for the pictures of the documents, but for those with a rule of their own.
    for source in [*(root / "crates").rglob("*"), *(root / "packaging").rglob("*")]:
        for picture in re.findall(rb"docs/images[\w./-]*", source.read_bytes()) if source.is_file() else []:
            needed = jobs_of(source.relative_to(root).as_posix())
            assert (root / picture.decode()).is_file() and needed <= jobs_of(picture.decode()), f"{source} names {picture}"
    print("ok")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        sys.exit()
    tree = subprocess.run(["git", "ls-tree", "-r", "HEAD"], check=True, capture_output=True, text=True).stdout.splitlines()
    print("todo=" + json.dumps(plan(tree, passed_before(os.environ, tree))))
    print("stored=" + stored(tree))
