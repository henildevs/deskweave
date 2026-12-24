#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Writes the wiki page "Progress": how fast the work goes, and whether quality holds.

Usage: progress.py <wiki folder>     (needs `gh` and a clone with the full history)
       progress.py --self-test

Every number comes from git or GitHub. Values measured by CI are kept in progress.json in the
wiki, because GitHub deletes the logs they come from after some weeks.
"""

import html
import json
import re
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path
from statistics import median
from urllib.parse import quote

REPO = "henildevs/deskweave"
KIB_PER_MB = 1e6 / 1024
STEP = re.compile(r"^(\d\d[a-z]?)\d*:")  # 19f3 is a piece of 19f
# Rows of scripts/budget.sh in the log of the CI job "linux": the measured value and its limit.
# The wording changed once, so both forms are here.
BUDGET = {
    "size": re.compile(r"`deskweaved` file size \| (\d+) bytes \| <= (\d+)"),
    "rss": re.compile(r"RSS(?: after 10 s idle|\), idle) \| (\d+) KiB \| <= (\d+)"),
    "cpu": re.compile(r"CPU time over 30 s,? idle \| (\d+) ms \| <= (\d+)"),
}


def budget(log):
    found = {name: rows.search(log) for name, rows in BUDGET.items()}
    return {name: [int(m[1]), int(m[2])] for name, m in found.items() if m}


def run(*cmd, check=True):
    return subprocess.run(cmd, check=check, capture_output=True, text=True).stdout


def when(text):
    return datetime.fromisoformat(text.replace("Z", "+00:00"))


def clean(text):
    """Titles are written by whoever opens the pull request: no markup, no links."""
    return re.sub(r"://|www\.", " ", re.sub(r"[^\w .,:()+/-]", "", text))[:90]


def tests_at(commit):
    out = run("git", "grep", "-hE", r"^\s*#\[(tokio::)?test\b", commit, "--", "crates", check=False)
    return len(out.splitlines())


def result(conclusion, jobs):
    """A run that a newer push replaced says nothing about the code, unless a job had failed by then."""
    if conclusion == "success":
        return "passed"
    return "replaced" if "cancelled" in jobs and "failure" not in jobs else "failed"


def measured(runs):
    """The budget rows of the newest of these runs that measured the daemon."""
    for each in runs:
        for job in json.loads(run("gh", "api", f"repos/{REPO}/actions/runs/{each['id']}/jobs"))["jobs"]:
            if job["name"] == "linux" and job["conclusion"] == "success":
                return budget(run("gh", "run", "view", "-R", REPO, "--job", str(job["id"]), "--log", check=False))
    return {}


def ci_on_main(commit, branch):
    """(result of the first try of the first CI run of this commit on main, budget rows)"""
    path = f"repos/{REPO}/actions/workflows/ci.yml/runs?branch=main&head_sha={commit}"
    runs = json.loads(run("gh", "api", path))["workflow_runs"]
    runs = [r for r in runs if r["status"] == "completed"]
    if not runs:
        return None, {}
    # After a merge main does not repeat what passed in the pull request, so the numbers may be there.
    asked = f"repos/{REPO}/actions/workflows/ci.yml/runs?event=pull_request&per_page=10&branch={quote(branch)}"
    rows = measured(runs[:1]) or measured(
        [r for r in json.loads(run("gh", "api", asked))["workflow_runs"] if (r["head_repository"] or {}).get("full_name") == REPO])
    # A failure that a second try hides is still a failure.
    path = f"repos/{REPO}/actions/runs/{runs[-1]['id']}/attempts/1"
    first = json.loads(run("gh", "api", path))["conclusion"]
    jobs = json.loads(run("gh", "api", path + "/jobs"))["jobs"]
    # `all-checks` fails also when the run was only replaced.
    return result(first, [job["conclusion"] for job in jobs if job["name"] != "all-checks"]), rows


def checks(results):
    """The state of a pull request's checks; a check that is still running has no result."""
    if not results:
        return "none yet"
    if not all(results):
        return "failing" if "FAILURE" in results else "running"
    return "passing" if set(results) <= {"SUCCESS", "SKIPPED", "NEUTRAL"} else "failing"


def merged_steps(saved):
    fields = "number,title,createdAt,mergedAt,mergeCommit,isCrossRepository,headRefName"
    prs = json.loads(run("gh", "pr", "list", "-R", REPO, "--state", "merged", "--base", "main",
                         "-L", "500", "--json", fields))
    steps = []
    for pr in sorted(prs, key=lambda p: p["mergedAt"]):
        if pr["isCrossRepository"] or not (match := STEP.match(pr["title"])):
            continue
        step = saved.get(str(pr["number"]), {})
        commit = pr["mergeCommit"]["oid"]
        if step.get("main") not in ("passed", "failed", "replaced"):
            step["main"] = None
        if not step["main"] or not step.get("budget"):
            main, rows = ci_on_main(commit, pr["headRefName"])
            # GitHub forgets old runs; what was saved stays.
            step["main"] = step["main"] or main
            step["budget"] = rows or step.get("budget", {})
        step.update(number=pr["number"], id=match[1], title=clean(pr["title"]),
                    opened=pr["createdAt"], merged=pr["mergedAt"], tests=tests_at(commit))
        steps.append(step)
    return steps


def roadmap(text, done):
    """[(id, title, "done" | "started" | "open")]. An entry in parts has a line `Parts: 04a, 04b`."""
    entries = []
    for block in re.split(r"^### ", text, flags=re.M)[1:]:
        if not (head := re.match(r"(\d\d[a-z]?) (.+)", block)):
            continue
        line = re.search(r"^Parts: (.+)$", block, flags=re.M)
        parts = re.findall(r"\d\d[a-z]?", line[1]) if line else [head[1]]
        ready = sum(p in done for p in parts)
        state = "done" if ready == len(parts) else "started" if ready else "open"
        entries.append((head[1], head[2], state))
    return entries


def versions(releases):
    """Each version that people can get, the newest first, and how often its files were downloaded."""
    out = [r for r in releases if not r["draft"]]
    if not out:
        return []
    rows = [f"- **{clean(r['tag_name']).removeprefix('v')}**, {when(r['published_at']):%-d %b %Y}: downloaded "
            f"**{sum(a['download_count'] for a in r['assets'] if a['name'] != 'SHA256SUMS')}** times" for r in out]
    return ["## Versions", "", *rows[:5], ""]


def chart(panels, start, end, dark):
    """Small charts above each other on one time axis; each is (title, unit, points, limits)."""
    ink, soft, grid, axis, line, back = (
        ("#efefef", "#9c9c9c", "#303030", "#474747", "#a9cbdf", "#0d1117") if dark else
        ("#191919", "#666666", "#e7e7e7", "#c2c2c2", "#5f8ba6", "#ffffff"))
    width, left, right, height, gap = 760, 44, 92, 104, 58
    total = 14 + len(panels) * (height + gap) + 6
    span = max((end - start).total_seconds(), 1)

    def x(t):
        return left + (t - start).total_seconds() / span * (width - left - right)

    def text(px, py, s, color, size=12, extra=""):
        return f'<text x="{px:.1f}" y="{py:.1f}" fill="{color}" font-size="{size}" {extra}>{html.escape(s)}</text>'

    out = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {total}" role="img" '
           f'font-family="Helvetica, Arial, sans-serif"><title>Weave progress</title>'
           f'<rect width="{width}" height="{total}" fill="{back}"/>']
    for i, (title, unit, points, limits) in enumerate(panels):
        top = 34 + i * (height + gap)
        base = top + height
        high = max([v for _, v in points + limits] + [0]) * 1.08 or 1

        def y(v):
            return base - v / high * height

        out.append(text(left, top - 12, title, ink, 13, 'font-weight="600"'))
        for value in (0, high / 1.08):
            out.append(f'<line x1="{left}" x2="{width - right}" y1="{y(value):.1f}" y2="{y(value):.1f}" '
                       f'stroke="{grid if value else axis}"/>')
            out.append(text(left - 8, y(value) + 4, f"{value:.0f}" if value >= 100 else f"{value:.3g}", soft, 11, 'text-anchor="end"'))
        def steps_line(series, style):
            path = f"M{x(series[0][0]):.1f} {y(series[0][1]):.1f}"
            for t, v in series[1:]:
                path += f"H{x(t):.1f}V{y(v):.1f}"
            out.append(f'<path d="{path}H{x(end):.1f}" fill="none" {style}/>')

        if limits:
            steps_line(limits, f'stroke="{soft}" stroke-dasharray="4 4"')
            out.append(text(width - right, y(limits[-1][1]) - 6, "limit", soft, 11, 'text-anchor="end"'))
        if points:
            steps_line(points, f'stroke="{line}" stroke-width="2" stroke-linejoin="round"')
            for t, v in points:
                out.append(f'<circle cx="{x(t):.1f}" cy="{y(v):.1f}" r="4" fill="{line}" '
                           f'stroke="{back}" stroke-width="2"/>')
            last = points[-1][1]
            shown = f"{last:.1f}" if isinstance(last, float) else f"{last}"
            out.append(text(width - right + 8, y(last) + 4, f"{shown} {unit}".strip(), ink, 13, 'font-weight="600"'))
        days = (end - start).days
        ticks = [(start, "start"), (end, "end")] if days < 60 else [
            (start, "start"), (start + (end - start) / 2, "middle"), (end, "end")]
        for t, anchor in ticks:
            shown = f"{t:%d %b %H:%M}" if days < 4 else f"{t:%d %b %Y}"
            out.append(text(x(t), base + 16, shown, soft, 11, f'text-anchor="{anchor}"'))
    return "\n".join(out) + "\n</svg>\n"


def hours(seconds):
    return f"{seconds / 3600:.1f} h" if seconds < 48 * 3600 else f"{seconds / 86400:.1f} days"


def open_work():
    fields = "number,title,isDraft,isCrossRepository,statusCheckRollup"
    rows = []
    for pr in json.loads(run("gh", "pr", "list", "-R", REPO, "--state", "open", "-L", "500",
                             "--json", fields)):
        if pr["isCrossRepository"]:
            continue
        results = [c.get("conclusion") for c in pr["statusCheckRollup"]]
        state = "in work" if pr["isDraft"] else "in review"
        rows.append(f"| [#{pr['number']}](https://github.com/{REPO}/pull/{pr['number']}) "
                    f"| {clean(pr['title'])} | {state} | {checks(results)} |")
    return rows


def page(steps, entries, working, now, releases=()):
    start = when(steps[0]["opened"])
    took = [(when(s["merged"]) - when(s["opened"])).total_seconds() for s in steps]
    checked = [s for s in steps if s["main"] in ("passed", "failed")]
    good = sum(s["main"] == "passed" for s in checked)
    week = sum((now - when(s["merged"])).days < 7 for s in steps)
    count = {state: sum(e[2] == state for e in entries) for state in ("done", "started", "open")}

    def series(name, unit, which=0):
        return [(when(s["merged"]), s["budget"][name][which] / unit) for s in steps if name in s["budget"]]

    def cell(step, name, unit, form):
        return form.format(step["budget"][name][0] / unit) if name in step["budget"] else "not measured"

    def tile(name, unit, form):
        measured = [s for s in steps if name in s["budget"]]
        if not measured:
            return "**not measured**"
        return f"**{cell(measured[-1], name, unit, form)}** of " + form.format(measured[-1]["budget"][name][1] / unit)

    lines = [
        "<!-- Written by scripts/progress.py. Changes made here are lost. -->",
        "",
        '<picture><source media="(prefers-color-scheme: dark)" srcset="images/numbers-dark.svg">'
        '<img alt="In numbers" src="images/numbers-light.svg" width="100%"></picture>',
        "",
        f"Updated by itself on {now:%Y-%m-%d %H:%M} UTC, after every CI run.",
        "",
        *versions(releases),
        "## Speed", "",
        f"- Steps merged: **{len(steps)}**",
        f"- Of these, in the last 7 days: **{week}**",
        f"- Usual time from pull request to merge: **{hours(median(took))}**",
        f"- Roadmap: **{count['done']} of {len(entries)}** done, {count['started']} started",
        "",
        "## Quality", "",
        f"- Main branch passed at the first try after a step was merged: **{good} of {len(checked)}**",
        f"- Automated tests: **{steps[-1]['tests']}**",
        "",
        "## Lightness, on Linux", "",
        f"- Memory while idle: {tile('rss', KIB_PER_MB, '{:.1f} MB')}",
        f"- Processor time used in 30 s of idling: {tile('cpu', 1, '{:.0f} ms')}",
        f"- Size of the program: {tile('size', 1e6, '{:.1f} MB')}",
        "",
        '<picture><source media="(prefers-color-scheme: dark)" srcset="images/progress-dark.svg">'
        '<img alt="Steps merged, automated tests, memory and program size over time. The table below has the '
        'numbers." src="images/progress-light.svg"></picture>',
        "",
        "Quality holds if tests grow with the steps, and memory and size stay under their limits. CI rejects "
        "a change that goes over a limit. The dashed line shows each limit as it was at that step.",
        "",
        "## Being worked on", "",
        *(["| Pull request | Step | State | Checks |", "|---|---|---|---|", *working] if working else ["Nothing is open."]),
        "",
        "## Every step", "", "<details><summary>Show the table</summary>", "",
        "| Step | Merged (UTC) | Time to merge | Tests | Memory | Processor, 30 s idle | Size | Main after the merge |",
        "|---|---|---|---|---|---|---|---|",
    ]
    for s, seconds in reversed(list(zip(steps, took))):
        lines.append(f"| [{s['title']}](https://github.com/{REPO}/pull/{s['number']}) | {when(s['merged']):%d %b %H:%M} "
                     f"| {hours(seconds)} | {s['tests']} | {cell(s, 'rss', KIB_PER_MB, '{:.1f} MB')} "
                     f"| {cell(s, 'cpu', 1, '{:.0f} ms')} | {cell(s, 'size', 1e6, '{:.1f} MB')} | {s['main'] or 'no result yet'} |")
    lines += ["", "</details>", "", "## Roadmap", "", "<details><summary>Show the table</summary>", "", "| | Entry | State |", "|---|---|---|"]
    lines += [f"| {i} | {title} | {state} |" for i, title, state in entries]
    lines += ["", "</details>"]
    panels = [
        ("Steps merged", "", [(start, 0)] + [(when(s["merged"]), n) for n, s in enumerate(steps, 1)], []),
        ("Automated tests", "", [(when(s["merged"]), s["tests"]) for s in steps], []),
        ("Memory while idle on Linux, MB", "MB", series("rss", KIB_PER_MB), series("rss", KIB_PER_MB, 1)),
        ("Size of the program on Linux, MB", "MB", series("size", 1e6), series("size", 1e6, 1)),
    ]
    return "\n".join(lines) + "\n", {m: chart(panels, start, now, m == "dark") for m in ("light", "dark")}


def self_test():
    text = "### 01 First\nx\n### 04 Mouse (KVM)\nParts: 04a, 04b\n### 05 Later\n"
    assert [e[2] for e in roadmap(text, {"01", "04a"})] == ["done", "started", "open"]
    assert roadmap(text, {"01", "04a", "04b"})[1] == ("04", "Mouse (KVM)", "done")
    assert "http://" not in clean("05: http://a.b") and "www." not in clean("05: ww<w.a.b")
    assert result("success", ["success", "skipped"]) == "passed"
    assert result("cancelled", ["success", "cancelled"]) == result("failure", ["cancelled"]) == "replaced"
    assert result("cancelled", ["failure", "cancelled"]) == result("startup_failure", []) == "failed"
    assert checks(["SUCCESS", "SKIPPED"]) == "passing" and checks(["SUCCESS", "CANCELLED"]) == "failing"
    assert checks(["SUCCESS", ""]) == "running" and checks([]) == "none yet"
    assert "<" not in clean("01: <img src=x> [a](http://b) | c") and "|" not in clean("a | b")
    step = dict(number=1, id="01", title="01: First", opened="2026-01-01T00:00:00Z",
                merged="2026-01-01T06:00:00Z", tests=5, budget={}, main=None)
    text, charts = page([step], roadmap(text, {"01"}), [], when("2026-01-02T00:00:00Z"))
    assert "6.0 h" in text and "not measured" in text and "0 of 0" in text
    assert charts["dark"] != charts["light"] and charts["light"].endswith("</svg>\n")
    files = [{"name": "a.deb", "download_count": 3}, {"name": "SHA256SUMS", "download_count": 9}]
    out = dict(tag_name="v0.1.0", published_at="2026-01-01T00:00:00Z", assets=files, draft=False)
    assert versions([{**out, "draft": True}]) == [] and "## Versions" not in text
    assert versions([out])[2] == "- **0.1.0**, 1 Jan 2026: downloaded **3** times"
    assert STEP.match("19f3: Files")[1] == "19f" and STEP.match("02b: x")[1] == "02b" and not STEP.match("Plan 19: x")
    old = "| `deskweaved` RSS after 10 s idle | 5912 KiB | <= 7168 KiB | ok |"
    new = "| Total memory (RSS), idle | 5892 KiB | <= 7168 KiB | ok |\n| CPU time over 30 s, idle | 0 ms | <= 20 ms |"
    assert budget(old) == {"rss": [5912, 7168]} and budget(new) == {"rss": [5892, 7168], "cpu": [0, 20]}
    print("ok")


def main():
    if sys.argv[1:] == ["--self-test"]:
        return self_test()
    wiki = Path(sys.argv[1])
    data = wiki / "progress.json"
    saved = json.loads(data.read_text()) if data.exists() else {}
    steps = merged_steps(saved)
    entries = roadmap(Path("docs/plan/00-roadmap.md").read_text(), {s["id"] for s in steps})
    text, charts = page(steps, entries, open_work(), datetime.now(timezone.utc),
                        json.loads(run("gh", "api", f"repos/{REPO}/releases")))
    (wiki / "Progress.md").write_text(text)
    for mode, svg in charts.items():
        (wiki / "images" / f"progress-{mode}.svg").write_text(svg)
    data.write_text(json.dumps({s["number"]: s for s in steps}, indent=1) + "\n")


if __name__ == "__main__":
    main()
