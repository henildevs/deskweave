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

REPO = "henildevs/deskweave"
MAX_DAEMON_MB = 6291456 / 1e6  # MAX_DAEMON_BYTES in scripts/budget.sh
STEP = re.compile(r"^(\d\d[a-z]?):")
SIZE = re.compile(r"`deskweaved` file size \| (\d+) bytes")


def run(*cmd, check=True):
    return subprocess.run(cmd, check=check, capture_output=True, text=True).stdout


def when(text):
    return datetime.fromisoformat(text.replace("Z", "+00:00"))


def clean(text):
    """Titles are written by whoever opens the pull request: no markup, no links."""
    return re.sub(r"[^\w .,:()+/-]", "", text)[:90]


def tests_at(commit):
    out = run("git", "grep", "-hE", r"^\s*#\[(tokio::)?test\b", commit, "--", "crates", check=False)
    return len(out.splitlines())


def ci_on_main(commit):
    """(result of the last finished CI run of this commit on main, daemon size on Linux)"""
    path = f"repos/{REPO}/actions/workflows/ci.yml/runs?branch=main&head_sha={commit}"
    runs = json.loads(run("gh", "api", path))["workflow_runs"]
    runs = [r for r in runs if r["status"] == "completed"]
    if not runs:
        return None, None
    jobs = json.loads(run("gh", "api", f"repos/{REPO}/actions/runs/{runs[0]['id']}/jobs"))["jobs"]
    size = None
    for job in jobs:
        if job["name"] == "linux":
            log = run("gh", "run", "view", "-R", REPO, "--job", str(job["id"]), "--log", check=False)
            size = next((int(m[1]) for m in SIZE.finditer(log)), None)
    # The first attempt counts: a failure that a second try hides is still a failure.
    first = runs[-1]
    failed = first["conclusion"] != "success" or first["run_attempt"] > 1
    return "failed" if failed else "passed", size


def merged_steps(saved):
    fields = "number,title,createdAt,mergedAt,mergeCommit"
    prs = json.loads(run("gh", "pr", "list", "-R", REPO, "--state", "merged", "--base", "main",
                         "-L", "500", "--json", fields))
    steps = []
    for pr in sorted(prs, key=lambda p: p["mergedAt"]):
        if not (match := STEP.match(pr["title"])):
            continue
        step = saved.get(str(pr["number"]), {})
        commit = pr["mergeCommit"]["oid"]
        if step.get("main") is None or step.get("size") is None:
            step["main"], size = ci_on_main(commit)
            step["size"] = size or step.get("size")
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


def chart(panels, start, end, dark):
    """Small charts above each other on one time axis; each is (title, unit, points, limit)."""
    ink, soft, grid, axis, line, back = (
        ("#efefef", "#9c9c9c", "#303030", "#474747", "#338ced", "#191919") if dark else
        ("#191919", "#666666", "#e7e7e7", "#c2c2c2", "#257de0", "#ffffff"))
    width, left, right, height, gap = 760, 44, 92, 104, 58
    total = 14 + len(panels) * (height + gap) + 6
    span = max((end - start).total_seconds(), 1)

    def x(t):
        return left + (t - start).total_seconds() / span * (width - left - right)

    def text(px, py, s, color, size=12, extra=""):
        return f'<text x="{px:.1f}" y="{py:.1f}" fill="{color}" font-size="{size}" {extra}>{html.escape(s)}</text>'

    out = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {total}" role="img" '
           f'font-family="Helvetica, Arial, sans-serif"><title>Deskweave progress</title>'
           f'<rect width="{width}" height="{total}" fill="{back}"/>']
    for i, (title, unit, points, limit) in enumerate(panels):
        top = 34 + i * (height + gap)
        base = top + height
        high = max([v for _, v in points] + [limit or 0]) * 1.08 or 1

        def y(v):
            return base - v / high * height

        out.append(text(left, top - 12, title, ink, 13, 'font-weight="600"'))
        for value in (0, high / 1.08):
            out.append(f'<line x1="{left}" x2="{width - right}" y1="{y(value):.1f}" y2="{y(value):.1f}" '
                       f'stroke="{grid if value else axis}"/>')
            out.append(text(left - 8, y(value) + 4, f"{value:.3g}", soft, 11, 'text-anchor="end"'))
        if limit:
            out.append(f'<line x1="{left}" x2="{width - right}" y1="{y(limit):.1f}" y2="{y(limit):.1f}" '
                       f'stroke="{soft}" stroke-dasharray="4 4"/>')
            out.append(text(width - right, y(limit) - 6, "limit", soft, 11, 'text-anchor="end"'))
        if points:
            path = f"M{x(points[0][0]):.1f} {y(points[0][1]):.1f}"
            for t, v in points[1:]:
                path += f"H{x(t):.1f}V{y(v):.1f}"
            path += f"H{x(end):.1f}"
            out.append(f'<path d="{path}" fill="none" stroke="{line}" stroke-width="2" stroke-linejoin="round"/>')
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
    for pr in json.loads(run("gh", "pr", "list", "-R", REPO, "--state", "open", "--json", fields)):
        if pr["isCrossRepository"]:
            continue
        results = [c.get("conclusion") for c in pr["statusCheckRollup"]]
        checks = ("failing" if "FAILURE" in results else
                  "passing" if results and all(results) else "running")
        state = "in work" if pr["isDraft"] else "in review"
        rows.append(f"| [#{pr['number']}](https://github.com/{REPO}/pull/{pr['number']}) "
                    f"| {clean(pr['title'])} | {state} | {checks} |")
    return rows


def page(steps, entries, working, now):
    start = when(steps[0]["opened"])
    took = [(when(s["merged"]) - when(s["opened"])).total_seconds() for s in steps]
    checked = [s for s in steps if s["main"]]
    good = sum(s["main"] == "passed" for s in checked)
    days = max((now - start).total_seconds() / 86400, 1)
    count = {state: sum(e[2] == state for e in entries) for state in ("done", "started", "open")}
    sizes = [s for s in steps if s["size"]]
    size_now = f"{sizes[-1]['size'] / 1e6:.1f} MB" if sizes else "not measured"
    lines = [
        "<!-- Written by scripts/progress.py. Changes made here are lost. -->",
        "",
        f"Updated by itself on {now:%Y-%m-%d %H:%M} UTC, after every CI run.",
        "",
        "| Speed | | Quality | |", "|---|---|---|---|",
        f"| Steps merged | **{len(steps)}** | Main branch healthy after a merge | **{good} of {len(checked)}** |",
        f"| Steps per day, on average | **{len(steps) / days:.1f}** | Automated tests | **{steps[-1]['tests']}** |",
        f"| Usual time from pull request to merge | **{hours(median(took))}** "
        f"| Size of the program, of {MAX_DAEMON_MB:.1f} MB allowed | **{size_now}** |",
        f"| Roadmap | **{count['done']} of {len(entries)}** done, {count['started']} started | | |",
        "",
        '<picture><source media="(prefers-color-scheme: dark)" srcset="images/progress-dark.svg">'
        '<img alt="Steps merged, automated tests and program size over time. The table below has the '
        'numbers." src="images/progress-light.svg"></picture>',
        "",
        "Quality holds if tests grow with the steps and the size stays under its limit.",
        "",
        "## Being worked on", "",
        *(["| Pull request | Step | State | Checks |", "|---|---|---|---|", *working] if working else ["Nothing is open."]),
        "",
        "## Every step", "",
        "| Step | Merged (UTC) | Time to merge | Tests | Size, Linux | Main after the merge |",
        "|---|---|---|---|---|---|",
    ]
    for s, seconds in reversed(list(zip(steps, took))):
        size = f"{s['size'] / 1e6:.1f} MB" if s["size"] else "not measured"
        lines.append(f"| [{s['title']}](https://github.com/{REPO}/pull/{s['number']}) | {when(s['merged']):%d %b %H:%M} "
                     f"| {hours(seconds)} | {s['tests']} | {size} | {s['main'] or 'not checked yet'} |")
    lines += ["", "## Roadmap", "", "| | Entry | State |", "|---|---|---|"]
    lines += [f"| {i} | {title} | {state} |" for i, title, state in entries]
    panels = [
        ("Steps merged", "", [(start, 0)] + [(when(s["merged"]), n) for n, s in enumerate(steps, 1)], None),
        ("Automated tests", "", [(when(s["merged"]), s["tests"]) for s in steps], None),
        ("Size of the program on Linux, MB", "MB", [(when(s["merged"]), s["size"] / 1e6) for s in sizes], MAX_DAEMON_MB),
    ]
    return "\n".join(lines) + "\n", {m: chart(panels, start, now, m == "dark") for m in ("light", "dark")}


def self_test():
    text = "### 01 First\nx\n### 04 Mouse (KVM)\nParts: 04a, 04b\n### 05 Later\n"
    assert [e[2] for e in roadmap(text, {"01", "04a"})] == ["done", "started", "open"]
    assert roadmap(text, {"01", "04a", "04b"})[1] == ("04", "Mouse (KVM)", "done")
    assert "<" not in clean("01: <img src=x> [a](http://b) | c") and "|" not in clean("a | b")
    step = dict(number=1, id="01", title="01: First", opened="2026-01-01T00:00:00Z",
                merged="2026-01-01T06:00:00Z", tests=5, size=None, main=None)
    text, charts = page([step], roadmap(text, {"01"}), [], when("2026-01-02T00:00:00Z"))
    assert "6.0 h" in text and "not measured" in text and "0 of 0" in text
    assert charts["dark"] != charts["light"] and charts["light"].endswith("</svg>\n")
    print("ok")


def main():
    if sys.argv[1:] == ["--self-test"]:
        return self_test()
    wiki = Path(sys.argv[1])
    data = wiki / "progress.json"
    saved = json.loads(data.read_text()) if data.exists() else {}
    steps = merged_steps(saved)
    entries = roadmap(Path("docs/plan/00-roadmap.md").read_text(), {s["id"] for s in steps})
    text, charts = page(steps, entries, open_work(), datetime.now(timezone.utc))
    (wiki / "Progress.md").write_text(text)
    for mode, svg in charts.items():
        (wiki / "images" / f"progress-{mode}.svg").write_text(svg)
    data.write_text(json.dumps({s["number"]: s for s in steps}, indent=1) + "\n")


if __name__ == "__main__":
    main()
