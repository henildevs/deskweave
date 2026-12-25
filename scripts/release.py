#!/usr/bin/env python3
"""Says whether this commit can be released, and writes the text of the release. For release.yml.

release.py <file for the text>    prints version= and title=, or stops and says everything that is wrong.
                                  DRAFT=true also wants the branch `main`, and that CI passed there.
release.py --self-test            also tries the step of release.yml that makes the draft, with a made-up GitHub.
"""
import contextlib
import io
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import tomllib
from unittest import mock

ROOT = pathlib.Path(__file__).parent.parent
FILES = ["deskweave-linux-x86_64.deb", "deskweave-linux-x86_64.rpm", "deskweave-mac-universal.dmg"]
# The switch for Windows. False: a release has no file for Windows, and says nothing about it. ci.yml makes and tries the
# installer all the same. The links in docs/install.md and README.md have to go with it.
WINDOWS = True
WINDOWS_FILE = "deskweave-windows-x86_64.exe"

# Below the section of CHANGELOG.md. The links count from the moment the release is public, which makes the tag.
TEXT = """
## Install

| File | For |
|---|---|
| `deskweave-linux-x86_64.deb` | Ubuntu 22.04 and newer, Debian 12 and newer |
| `deskweave-linux-x86_64.rpm` | Fedora, openSUSE Leap 16 and Tumbleweed |
| `deskweave-mac-universal.dmg` | macOS 13 and newer, Intel and Apple silicon |
{windows}
**On a Mac:** Apple has not checked this app, so macOS stops it at the first start. In
[Installing {name}]({page}) stands what it says and what you can do, and also how to update and remove {name}, and
how to check where a file comes from.
{windows_too}"""
WINDOWS_TEXT = f"| `{WINDOWS_FILE}` | Windows 11, Intel and AMD, tried once on ARM |\n"
WINDOWS_TOO = """
**On Windows:** nobody has signed this file, so Windows does not know who made it, and warns when you open it. The same page
says why, and what you can do.
"""


def section(changelog, version):
    """What stands in CHANGELOG.md below `## <version>`, or nothing."""
    found = re.search(rf"^## {re.escape(version)}(?: [^\n]*)?\n(.*?)(?=^## |\Z)", changelog, re.M | re.S)
    return found[1].strip() if found else ""


def problems(version, changelog, tags, draft, ref, runs):
    """`runs`: those of ci.yml for this commit, as GitHub lists them."""
    if not re.fullmatch(r"(0|[1-9]\d*)(\.(0|[1-9]\d*)){2}", version):
        return [f'"{version}" in Cargo.toml is no version like 1.2.3']
    wrong = []
    if f"refs/tags/v{version}" in tags:
        wrong.append(f"v{version} exists already. A release is never changed: raise the version in Cargo.toml")
    if not section(changelog, version):
        wrong.append(f"CHANGELOG.md says nothing below a line \"## {version}\"")
    if draft and ref != "refs/heads/main":
        wrong.append(f"only main can be released, and this is {ref}")
    # Only the run that somebody starts by hand does every job, Apple silicon too.
    ours = [r for r in runs if r["event"] == "workflow_dispatch" and r["head_branch"] == "main"]
    if draft and not any(r["conclusion"] == "success" for r in ours):
        wrong.append("the full CI has not passed for this commit on main. Start what failed again, or all of it "
                     "with: gh workflow run ci.yml --ref main")
    return wrong


def output(*command):
    return subprocess.run(command, check=True, capture_output=True, text=True, cwd=ROOT).stdout


def main(notes):
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    name = re.search(r'^ *"(.*)"$', (ROOT / "crates/deskweave-core/src/name.rs").read_text(), re.M)[1]
    changelog = (ROOT / "CHANGELOG.md").read_text()
    tags = [line.split("\t")[1] for line in output("git", "ls-remote", "--tags", "origin").splitlines()]
    repo, commit = os.environ["GITHUB_REPOSITORY"], os.environ["GITHUB_SHA"]
    if output("git", "rev-parse", "HEAD").strip() != commit:
        sys.exit("error: another commit is checked out")
    draft = os.environ["DRAFT"] == "true"
    runs = json.loads(output("gh", "api", f"repos/{repo}/actions/workflows/ci.yml/runs?head_sha={commit}&per_page=100"))
    wrong = problems(version, changelog, tags, draft, os.environ["GITHUB_REF"], runs["workflow_runs"])
    for problem in wrong:
        print(f"::error::{problem}", file=sys.stderr)
    if wrong:
        sys.exit(1)
    page = f"https://github.com/{repo}/blob/v{version}/docs/install.md"
    pathlib.Path(notes).write_text(section(changelog, version) + "\n" + TEXT.format(
        name=name, page=page, windows=WINDOWS_TEXT * WINDOWS, windows_too=WINDOWS_TOO * WINDOWS))
    print(f"version={version}\ntitle={name} {version}\nwindows={str(WINDOWS).lower()}")


# Stands in for `gh`, and keeps the releases in the file $STATE: {"tags": [], "releases": [], "breaks": ""}.
GH = r'''#!/usr/bin/env python3
import hashlib, json, os, pathlib, subprocess, sys
state = json.loads(pathlib.Path(os.environ["STATE"]).read_text())
args = sys.argv[1:]
def save(): pathlib.Path(os.environ["STATE"]).write_text(json.dumps(state))
def answer(it): sys.exit(subprocess.run(["jq", "-r", args[args.index("--jq") + 1]], input=json.dumps(it), text=True).returncode)
if args[:2] == ["release", "create"]:
    files = args[3:args.index("--draft")]
    assets = [{"name": pathlib.Path(f).name, "digest": "sha256:" + hashlib.sha256(pathlib.Path(f).read_bytes()).hexdigest()} for f in files]
    if state["breaks"] == "upload": assets.pop()
    if state["breaks"] == "damage": assets[0]["digest"] = "sha256:0"
    state["releases"].append({"id": 100 + len(state["releases"]), "draft": True, "tag_name": args[2], "assets": assets, "target": args[args.index("--target") + 1]})
    save()
    sys.exit(state["breaks"] == "upload")
path = next(a for a in args if a.startswith("repos/"))
if "--method" in args:
    gone = int(path.split("/")[-1])
    assert any(r["id"] == gone and r["draft"] for r in state["releases"]), "only a draft may go"
    state["releases"] = [r for r in state["releases"] if r["id"] != gone]
    save()
elif "/matching-refs/tags/" in path: answer([{"ref": t} for t in state["tags"] if t.startswith("refs/tags/" + path.split("/")[-1])])
elif path.endswith("/assets"): answer(next(r for r in state["releases"] if str(r["id"]) == path.split("/")[-2])["assets"])
elif path.endswith("/releases?per_page=100"): answer(state["releases"])
else: sys.exit("what is " + path)
'''


def self_test():
    good = {"version": "1.2.3", "changelog": "# Changes\n\n## 1.2.4\nlater\n\n## 1.2.3 (today)\n\nNew.\n\n## 1.2.30\nx",
            "tags": ["refs/tags/v1.2.30", "refs/tags/v1.2.2"], "draft": True, "ref": "refs/heads/main",
            "runs": [{"event": "workflow_dispatch", "head_branch": "main", "conclusion": "success"}]}
    assert problems(**good) == [] and section(good["changelog"], "1.2.3") == "New."
    run = good["runs"][0]
    for change, says in [
        ({"version": "1.2.3-rc1"}, "no version"), ({"version": "1.2"}, "no version"), ({"version": "1.2.3\nx=y"}, "no version"),
        ({"tags": ["refs/tags/v1.2.3"]}, "exists already"),
        ({"changelog": "# Changes\n## 1.2.30\nx"}, "says nothing"), ({"changelog": "## 1.2.3\n\n## 1.2.2\nx"}, "says nothing"),
        ({"ref": "refs/heads/other"}, "only main"), ({"ref": "refs/tags/main"}, "only main"),
        ({"runs": []}, "CI has not"), ({"runs": [run | {"conclusion": "failure"}]}, "CI has not"),
        ({"runs": [run | {"conclusion": None}]}, "CI has not"), ({"runs": [run | {"event": "pull_request"}]}, "CI has not"),
        ({"runs": [run | {"event": "push"}]}, "CI has not"),
        ({"runs": [run | {"head_branch": "other"}]}, "CI has not"),
    ]:
        found = problems(**good | change)
        assert len(found) == 1 and says in found[0], (change, found)
    assert problems(**good | {"draft": False, "ref": "refs/heads/other", "runs": []}) == [], "a rehearsal needs neither"

    workflow = (ROOT / ".github/workflows/release.yml").read_text()
    jobs = dict(re.findall(r"(?ms)^  ([\w-]+):\n(.*?)(?=^  [\w-]+:\n|\Z)", workflow.split("\njobs:\n")[1]))
    # Rights: nothing for the whole workflow, and only the job without any code of ours may write.
    assert re.search(r"^permissions: \{\}$", workflow, re.M) and re.findall(r"^  (\w+):$", workflow.split("\npermissions:")[0], re.M) == ["workflow_dispatch"]
    for job, text in jobs.items():
        assert re.search(r"^    timeout-minutes: \d+$", text, re.M) and re.search(r"^    permissions:$", text, re.M), job
        assert (": write" in text) == (job == "draft"), job
        assert not re.search(r"cache", re.sub(r"#.*", "", text)), f"{job}: a release takes nothing from a cache"
    assert not re.search(r"checkout|scripts/|cargo", re.sub(r"#.*", "", jobs["draft"])), "code in the job that may write"
    assert set(re.search(r"needs: \[(.*)\]", jobs["draft"])[1].split(", ")) == set(jobs) - {"draft", "mac-half"}
    # The key that signs the Mac app: one job has it, only on main, and starts nothing that could read it. The others check it.
    bare = {job: re.sub(r"#.*", "", text) for job, text in jobs.items()}
    assert [job for job, text in bare.items() if "secrets." in text or "environment:" in text] == ["mac"], "who has the key"
    assert "secrets." not in workflow.split("\njobs:\n")[0], "a secret for every step"
    assert "    environment: ${{ github.ref == 'refs/heads/main' && 'release' || '' }}\n" in bare["mac"]
    assert re.findall(r"scripts/\S+", bare["mac"]) == ["scripts/mac-app.sh"] and "cargo" not in bare["mac"], "a program beside the key"
    assert "      RELEASED: ${{ github.ref == 'refs/heads/main' }}\n" in bare["mac-try"]
    here = "github.repository == 'henildevs/deskweave'"  # a fork makes nothing that looks like our release
    assert f"""    if: >-
      !cancelled() && inputs.draft && github.ref == 'refs/heads/main' && {here}
      && needs.linux-try.result == 'success' && needs.mac-try.result == 'success'
      && needs.windows-try.result == (needs.check.outputs.windows == 'true' && 'success' || 'skipped')
""" in jobs["draft"]
    # The switch: the page for people says the same as the release, and the installer has what ci.yml has tried.
    assert "    if: needs.check.outputs.windows == 'true'\n" in jobs["windows"] and "    needs: windows\n" in jobs["windows-try"]
    for page in ("docs/install.md", "README.md"):
        assert (f"releases/latest/download/{WINDOWS_FILE}" in (ROOT / page).read_text()) == WINDOWS, page
    assert "      windows: ${{ steps.check.outputs.windows }}\n" in jobs["check"], "the switch does not reach the jobs"
    for on in (False, True):  # main() itself, with a GitHub and a git that find nothing
        with tempfile.TemporaryDirectory() as folder, contextlib.redirect_stdout(io.StringIO()) as said, \
                mock.patch.multiple(__name__, WINDOWS=on, problems=lambda *_: [], output=lambda tool, *_: '{"workflow_runs": []}' if tool == "gh" else ""), \
                mock.patch.dict(os.environ, {"GITHUB_REPOSITORY": "o/r", "GITHUB_SHA": "", "GITHUB_REF": "", "DRAFT": "false"}):
            main(f"{folder}/notes.md")
            notes = pathlib.Path(folder, "notes.md").read_text()
        assert f"\nwindows={'true' if on else 'false'}\n" in said.getvalue(), said.getvalue()
        assert f"Apple silicon |\n{WINDOWS_TEXT * on}\n" in notes and notes.endswith(f"comes from.\n{WINDOWS_TOO * on}"), notes
        assert (WINDOWS_FILE in notes) == ("**On Windows:**" in notes) == on, notes
    features = [re.search(r"^  WINDOWS_FEATURES: (.*)$", (ROOT / f".github/workflows/{name}.yml").read_text(), re.M)[1] for name in ("ci", "release")]
    assert features[0] == features[1]
    assert f"    if: {here} " in jobs["check"]
    for job, text in jobs.items():
        assert job == "check" or re.search(r"^    needs: \S", text, re.M) and "always()" not in text, f"{job} runs without `check`"
    for uses in re.findall(r"uses: (.*)", workflow):
        assert re.fullmatch(r"[\w/-]+@[0-9a-f]{40} # v[\d.]+", uses), uses
    # What would let a red step or a missing system pass.
    assert "continue-on-error" not in workflow and "|| true" not in workflow
    assert re.search(r"^concurrency:$", workflow, re.M)
    for piece in re.split(r"(?m)^      - ", workflow):
        assert "| tee " not in piece or re.search(r"^        shell: bash$", piece, re.M), "without `shell: bash` a pipe hides an error"
        assert "actions/upload-artifact@" not in piece or "if-no-files-found: error" in piece, piece
    systems = "['ubuntu:22.04', 'ubuntu:24.04', 'ubuntu:26.04', 'debian:12', 'debian:13', 'fedora:45', 'opensuse/leap:16.0']"
    assert f"        system: {systems}\n" in jobs["linux-try"] and "        os: [macos-26-intel, macos-15-intel, macos-26]\n" in jobs["mac-try"]
    assert all("sha256sum --check --strict" in jobs[job] for job in ("linux-try", "windows-try")) and "shasum -a 256 -c" in jobs["mac-try"]
    # Each installer is really tried, and an update with the newer one.
    for job, tries in {"linux-try": 'scripts/try-package.sh "$SYSTEM" packages newer', "mac-try": f"scripts/try-mac-image.sh image/{FILES[2]} x86_64 arm64",
                       "windows-try": f"./scripts/try-windows.ps1 installer/{WINDOWS_FILE} newer/{WINDOWS_FILE} pictures"}.items():
        assert f"\n      - run: {tries}\n" in jobs[job], f"{job} does not try what people get"
    assert re.search(r"uses: actions/attest@.*\n        with:\n          subject-path: files/\*\n", jobs["draft"])
    for script in re.findall(r"^( +)run: \|\n((?:\1  .*\n|\n)+)", workflow, re.M):
        assert "${{" not in script[1], "values go into a script by `env`"

    def step(name):
        text = re.search(rf"(?ms)^      - name: {name}\n(.*?)(?=^      (?:- |#)|\Z)", jobs["draft"])[1]
        return re.sub(r"^ {10}", "", re.search(r"(?ms)^        run: \|\n(.*?)(?=^ {8}\w)", text)[1], flags=re.M)

    commit = "c" * 40
    mine = {"id": 1, "draft": True, "tag_name": "v1.2.3", "assets": [{"name": "old", "digest": "sha256:1"}]}
    others = [{"id": 2, "draft": True, "tag_name": "v1.2.4", "assets": []}, {"id": 3, "draft": False, "tag_name": "v1.2.2", "assets": []}]
    for case, state, works in [
        ("the first", {}, True), ("a draft was left", {"releases": [mine, *others]}, True),
        ("two were left", {"releases": [mine, mine | {"id": 4}, *others]}, True),
        ("a similar tag", {"tags": ["refs/tags/v1.2.30"]}, True), ("released", {"tags": ["refs/tags/v1.2.3"]}, False),
        ("the upload breaks off", {"breaks": "upload", "releases": [mine, *others]}, False),
        ("a damaged file", {"breaks": "damage", "releases": others}, False),
        ("a file too many", {"extra": True}, False), ("a changed file", {"changed": True}, False),
        ("with Windows", {"windows": True}, True), ("Windows, and a file too many", {"windows": True, "extra": True}, False),
        ("a file for Windows that was left out", {"stray": True}, False),
    ]:
        files = FILES + [WINDOWS_FILE] * state.get("windows", False)
        with tempfile.TemporaryDirectory() as folder:
            tmp = pathlib.Path(folder)
            (tmp / "bin").mkdir()
            (tmp / "files").mkdir()
            (tmp / "bin/gh").write_text(GH)
            (tmp / "bin/gh").chmod(0o755)
            (tmp / "notes.md").write_text("notes")
            for file in files + ["another"] * state.get("extra", False) + [WINDOWS_FILE] * state.get("stray", False):
                (tmp / "files" / file).write_text(file)
            sums = subprocess.run(["sha256sum", *files], cwd=tmp / "files", capture_output=True, text=True, check=True).stdout.splitlines()
            if state.get("changed"):
                (tmp / "files" / FILES[0]).write_text("changed")
            (tmp / "state").write_text(json.dumps({"tags": [], "releases": [], "breaks": ""} | state))
            env = {"PATH": f"{tmp}/bin:{os.environ['PATH']}", "STATE": f"{tmp}/state", "GH_REPO": "o/r", "TAG": "v1.2.3",
                   "TITLE": "W 1.2.3", "GITHUB_SHA": commit, "GITHUB_STEP_SUMMARY": f"{tmp}/summary",
                   "LINUX": "\n".join(sums[:2]), "MAC": sums[2], "WINDOWS": "".join(sums[3:])}
            for name in ("Exactly the files that were tried", "Make the draft"):  # as GitHub starts them
                done = subprocess.run(["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", step(name)], cwd=tmp, env=env, capture_output=True, text=True)
                if done.returncode:
                    break
            assert (done.returncode == 0) == works, f"{case}: {done.stdout}{done.stderr}"
            left = json.loads((tmp / "state").read_text())["releases"]
            now = [r for r in left if r["tag_name"] == "v1.2.3"]
            assert [r for r in left if r not in now] == [r for r in others if r in state.get("releases", [])], case
            assert len(now) == works, f"{case}: {now}"
            if works:
                assert now[0]["target"] == commit and [a["name"] for a in now[0]["assets"]] == ["SHA256SUMS", *files], case
    print("ok")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    self_test() if sys.argv[1] == "--self-test" else main(sys.argv[1])
