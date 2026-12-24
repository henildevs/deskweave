#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Writes the wiki page "Progress": is the work on the road, is Weave still light, does it still work.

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
from datetime import datetime, timedelta, timezone
from pathlib import Path
from urllib.parse import quote

REPO = "henildevs/deskweave"
KIB_PER_MB = 1e6 / 1024
STEP = re.compile(r"^(\d\d[a-z]?\d*):")
# The CI job that measures each system.
SYSTEMS = {"Linux": "linux", "Mac": "macos-intel", "Windows": "windows"}
# Rows of scripts/budget.sh and budget.ps1 in the logs of these jobs: the measured value and its limit.
# The wording changed once, so both forms are here.
BUDGET = {
    "size": re.compile(r"`deskweaved` file size \| (\d+) bytes \| <= (\d+)"),
    "rss": re.compile(r"(?:RSS(?: after 10 s idle|\), idle)|Total memory \(working set\), idle) \| (\d+) KiB \| <= (\d+)"),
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


def written(log):
    """{commit: lines added and taken away} from `git log --format=%x00%H --numstat`; not what a tool writes."""
    sizes = {}
    for block in log.split("\0")[1:]:
        commit, *files = block.split("\n")
        rows = [f.split("\t") for f in files if f and not f.endswith((".lock", ".svg", "LICENSE"))]
        sizes[commit] = sum(int(plus) + int(minus) for plus, minus, _ in rows if plus != "-")
    return sizes


def result(conclusion, jobs):
    """A run that a newer push replaced says nothing about the code, unless a job had failed by then."""
    if conclusion == "success":
        return "passed"
    return "replaced" if "cancelled" in jobs and "failure" not in jobs else "failed"


def measured(runs):
    """{system: its budget rows}, each from the newest of these runs that measured it."""
    found = {}
    for each in runs:
        if len(found) == len(SYSTEMS):
            break
        jobs = json.loads(run("gh", "api", f"repos/{REPO}/actions/runs/{each['id']}/jobs?per_page=100"))["jobs"]
        for system, name in SYSTEMS.items():
            job = next((j for j in jobs if j["name"] == name and j["conclusion"] == "success"), None)
            if job and system not in found:
                rows = budget(run("gh", "run", "view", "-R", REPO, "--job", str(job["id"]), "--log", check=False))
                found.update({system: rows} if rows else {})
    return found


def ci_on_main(commit, branch):
    """(result of the first try of the first CI run of this commit on main, budget rows)"""
    path = f"repos/{REPO}/actions/workflows/ci.yml/runs?branch=main&head_sha={commit}"
    runs = json.loads(run("gh", "api", path))["workflow_runs"]
    runs = [r for r in runs if r["status"] == "completed"]
    if not runs:
        return None, {}
    # After a merge main does not repeat what passed in the pull request, so the numbers may be there.
    asked = f"repos/{REPO}/actions/workflows/ci.yml/runs?event=pull_request&per_page=10&branch={quote(branch)}"
    asked = json.loads(run("gh", "api", asked))["workflow_runs"]
    rows = measured(runs[:1] + [r for r in asked if (r["head_repository"] or {}).get("full_name") == REPO])
    # A failure that a second try hides is still a failure.
    path = f"repos/{REPO}/actions/runs/{runs[-1]['id']}/attempts/1"
    first = json.loads(run("gh", "api", path))["conclusion"]
    jobs = json.loads(run("gh", "api", path + "/jobs"))["jobs"]
    # `all-checks` fails also when the run was only replaced.
    return result(first, [job["conclusion"] for job in jobs if job["name"] != "all-checks"]), rows


def merged_steps(saved):
    """The steps, and (when, title, lines) of each change of any kind that was merged."""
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
        if not step["main"] or "systems" not in step:
            main, rows = ci_on_main(commit, pr["headRefName"])
            # GitHub forgets old runs; what was saved stays. Early steps saved only Linux, as `budget`.
            old = {"Linux": step.pop("budget")} if step.get("budget") else {}
            step["systems"] = {**old, **step.get("systems", {}), **rows}
            step["main"] = step["main"] or main
        step.update(number=pr["number"], id=match[1], title=clean(pr["title"]),
                    opened=pr["createdAt"], merged=pr["mergedAt"], tests=tests_at(commit))
        steps.append(step)
    sizes = written(run("git", "log", "--format=%x00%H", "--numstat"))
    return steps, sorted((when(pr["mergedAt"]), pr["title"], sizes.get(pr["mergeCommit"]["oid"], 0)) for pr in prs)


def roadmap(text, done):
    """[(id, title, "done" | "started" | "open", ready parts, all parts)].

    An entry in parts has a line `Parts: 04a, 19f1`. The part 04a is also done by its pieces 04a1, 04a2;
    a part whose pieces must all be there names each of them.
    """
    done, entries = done | {re.match(r"\d\d[a-z]?", d)[0] for d in done}, []
    for block in re.split(r"^### ", text, flags=re.M)[1:]:
        if not (head := re.match(r"(\d\d[a-z]?) (.+)", block)):
            continue
        line = re.search(r"^Parts: (.+)$", block, flags=re.M)
        parts = re.findall(r"\d\d[a-z]?\d*", line[1]) if line else [head[1]]
        ready = sum(p in done for p in parts)
        state = "done" if ready == len(parts) else "started" if ready else "open"
        entries.append((head[1], head[2], state, ready, len(parts)))
    return entries


COLORS = {"dark": ("#f2f3ee", "#a3a8ad", "#1b2026", "#a9cbdf"),
          "light": ("#1b1f22", "#5f656a", "#f2f3ee", "#4f7f9c")}


def drawing(width, height, title, parts):
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" role="img" '
            f'font-family="Helvetica, Arial, sans-serif"><title>{title}</title>' + "\n".join(parts) + "</svg>\n")


def words(x, y, text, color, size, extra=""):
    return f'<text x="{x:.1f}" y="{y:.1f}" fill="{color}" font-size="{size}" {extra}>{html.escape(text)}</text>'


def road(entries, merged, now, mode):
    """Days from left to right, milestones from top to bottom, the bigger a dot, the more was written that day."""
    ink, soft, back, line = COLORS[mode]
    days = [now.date() - timedelta(days=n) for n in range(13, -1, -1)]
    days = [d for d in days if d >= merged[0][0].date()]
    cells = {}
    for t, title, lines in merged:
        match = re.match(r"(?:Plan )?(\d\d)[a-z]?\d*:", title)
        key = (match[1] if match else "", t.date())
        cells[key] = cells.get(key, 0) + lines
    rows = []
    for number in sorted({i[:2] for i, *_ in entries}):
        if any((number, d) in cells for d in days):
            _, title, state, ready, parts = next(e for e in entries if e[0][:2] == number)
            rows.append((number, re.split(r"[,(]", title)[0].strip(), f"{ready} of {parts} parts" if state == "started" else state))
    rows.append(("", "Checks, documents, repairs", ""))
    most = max([lines for (_, d), lines in cells.items() if d in days] + [1])
    first, last, top, step = 270, 770, 52, 38
    high = top + len(rows) * step + 8
    out = [f'<rect width="900" height="{high}" rx="14" fill="{back}"/>']
    out.append(words(18, 30, "The bigger, the more was written", soft, 13))
    at = {d: first + (n + .5) * (last - first) / len(days) for n, d in enumerate(days)}
    out += [words(x, 30, f"{d:%-d %b}", soft, 13, 'text-anchor="middle"') for d, x in at.items()]
    for n, (number, title, state) in enumerate(rows):
        y, now_here = top + (n + .5) * step, "parts" in state
        out.append(f'<line x1="{first}" x2="{last}" y1="{y}" y2="{y}" stroke="{soft}" stroke-opacity=".3"/>')
        out.append(words(18, y + 5, title, ink if number else soft, 15, 'font-weight="700"' if now_here else ""))
        out.append(words(882, y + 5, state, ink if now_here else soft, 13, 'text-anchor="end"'))
        for d, x in at.items():
            if (number, d) in cells:
                size = max(17 * (cells[number, d] / most) ** .5, 3)
                out.append(f'<circle cx="{x:.1f}" cy="{y}" r="{size:.1f}" fill="{line if number else soft}"/>')
    return drawing(900, high, "Work on each milestone, day by day", out)


def chart(tiles, start, end, mode):
    """Tiles beside each other: (title, number, points, limits). Tiles with limits share one scale."""
    ink, soft, back, line = COLORS[mode]
    high, gap = 190, 16
    width = (900 - gap * (len(tiles) - 1)) / len(tiles)
    span = max((end - start).total_seconds(), 1)
    shared = max([v for tile in tiles for _, v in tile[2] + tile[3]] + [0])
    out = []
    for k, (title, number, points, limits) in enumerate(tiles):
        left = k * (width + gap)
        first, last, base = left + 18, left + width - 18, high - 32
        most = (shared if limits else max([v for _, v in points] + [0])) or 1

        def path(series):
            at = [(first + max((t - start).total_seconds(), 0) / span * (last - first), base - v / most * 72) for t, v in series]
            return at, f"M{at[0][0]:.1f} {at[0][1]:.1f}" + "".join(f"H{x:.1f}V{y:.1f}" for x, y in at[1:]) + f"H{last:.1f}"

        out += [f'<rect x="{left:.1f}" width="{width:.1f}" height="{high}" rx="14" fill="{back}"/>',
                words(first, 29, title, soft, 14), words(last, 30, number, ink, 22, 'font-weight="700" text-anchor="end"'),
                words(first, base + 19, f"{start:%-d %b}", soft, 12),
                words(last, base + 19, f"{end:%-d %b}", soft, 12, 'text-anchor="end"')]
        if points:
            at, d = path(points)
            out += [f'<path d="{d}V{base}H{at[0][0]:.1f}Z" fill="{line}" fill-opacity=".18"/>',
                    f'<path d="{d}" fill="none" stroke="{line}" stroke-width="2" stroke-linejoin="round"/>',
                    f'<circle cx="{last:.1f}" cy="{at[-1][1]:.1f}" r="4" fill="{line}"/>']
            if at[0][0] - first > 120:  # an empty start would look like a mistake
                out += [f'<line x1="{first}" x2="{at[0][0]:.1f}" y1="{base}" y2="{base}" stroke="{soft}" stroke-opacity=".5"/>',
                        words((first + at[0][0]) / 2, base - 28, "measured since", soft, 13, 'text-anchor="middle"'),
                        words((first + at[0][0]) / 2, base - 11, f"{points[0][0]:%-d %B}", soft, 13, 'text-anchor="middle"')]
        if limits:
            at, d = path(limits)
            out += [f'<path d="{d}" fill="none" stroke="{soft}" stroke-dasharray="4 4"/>',
                    words(last, at[-1][1] - 6, f"limit {limits[-1][1]:.1f}", soft, 12, 'text-anchor="end"')]
    return drawing(900, high, "Weave in numbers", out)


def page(steps, merged, entries, releases, now):
    site = f"https://github.com/{REPO}"
    done = sum(state == "done" for _, _, state, *_ in entries)
    started = [e for e in entries if e[2] == "started"]
    checked = [s for s in steps if s["main"] in ("passed", "failed")]

    def tile(system, name, unit):
        rows = [(when(s["merged"]), s["systems"][system][name]) for s in steps if name in s["systems"].get(system, {})]
        points, limits = ([(t, values[which] / unit) for t, values in rows] for which in (0, 1))
        return system, f"{points[-1][1]:.1f} MB" if points else "not measured", points, limits

    def green(n):
        last = checked[max(0, n - 9):n + 1]
        return 100 * sum(s["main"] == "passed" for s in last) / len(last)

    share = [(when(s["merged"]), green(n)) for n, s in enumerate(checked)]
    rows = {
        "memory": [tile(system, "rss", KIB_PER_MB) for system in SYSTEMS],
        "size": [tile(system, "size", 1e6) for system in SYSTEMS],
        "works": [("Automated tests", str(steps[-1]["tests"]), [(when(s["merged"]), s["tests"]) for s in steps], []),
                  ("Green at the first try, last 10 steps", f"{share[-1][1]:.0f} %" if share else "no result yet", share, [])],
    }
    start = when(steps[0]["merged"])
    charts = {f"{name}-{mode}": chart(tiles, start, now, mode) for name, tiles in rows.items() for mode in COLORS}
    charts |= {f"road-{mode}": road(entries, merged, now, mode) for mode in COLORS}

    def picture(name, said=None):
        said = said or ", ".join(f"{title}: {number}" for title, number, *_ in rows[name])
        return ('<picture><source media="(prefers-color-scheme: dark)" '
                f'srcset="images/progress-{name}-dark.svg"><img alt="{said}" '
                f'src="images/progress-{name}-light.svg" width="100%"></picture>')

    here = " and ".join(f"{title}, {ready} of {parts} parts" for _, title, _, ready, parts in started)
    lines = [
        "<!-- Written by scripts/progress.py. Changes made here are lost. -->",
        "",
        '<picture><source media="(prefers-color-scheme: dark)" srcset="images/numbers-dark.svg">'
        '<img alt="In numbers" src="images/numbers-light.svg" width="100%"></picture>',
        "",
    ]
    if out := next((r for r in releases if not r["draft"] and not r["prerelease"]), None):
        count = sum(a["download_count"] for a in out["assets"] if a["name"] != "SHA256SUMS")
        lines += [f"**Out now: Weave {clean(out['tag_name']).removeprefix('v')}**, since {when(out['published_at']):%-d %B %Y}, "
                  f"downloaded {count} times. [Get it]({site}/releases/latest)", ""]
    lines += [
        "## Are we on the road?", "",
        f"**{done} of {len(entries)} milestones are done.** Now: {here or 'nothing is started'}. [The whole road](Roadmap)", "",
        picture("road", "Work on each milestone, day by day"), "",
        "On the road, the dots wander down to the right. Grey dots are work that belongs to no milestone.", "",
        "## Are we still light?", "",
        "**Memory at rest**", "", picture("memory"), "",
        "**Size of the program**", "", picture("size"), "",
        "A change that goes over a limit does not go in. Both numbers are those of the part that always runs.", "",
        "## Does it still work?", "",
        picture("works"), "",
        "Every change must pass all tests before it goes in. The second number says how often nothing had to be "
        "repaired or repeated after that.", "",
        f"<sub>Written by itself on {now:%-d %B %Y, %H:%M} UTC. [All changes]({site}/pulls?q=is%3Apr+is%3Amerged)</sub>",
    ]
    return "\n".join(lines) + "\n", charts


def self_test():
    text = "### 01 First\nx\n### 04 Mouse (KVM)\nParts: 04a, 04b\n### 05 Later\n"
    assert [e[2] for e in roadmap(text, {"01", "04a"})] == ["done", "started", "open"]
    assert roadmap(text, {"01", "04a", "04b"})[1] == ("04", "Mouse (KVM)", "done", 2, 2)
    assert "http://" not in clean("05: http://a.b") and "www." not in clean("05: ww<w.a.b")
    assert result("success", ["success", "skipped"]) == "passed"
    assert result("cancelled", ["success", "cancelled"]) == result("failure", ["cancelled"]) == "replaced"
    assert result("cancelled", ["failure", "cancelled"]) == result("startup_failure", []) == "failed"
    assert "<" not in clean("01: <img src=x> [a](http://b) | c") and "|" not in clean("a | b")
    assert roadmap("### 19 W\nParts: 19a, 19f1, 19f2\n", {"19a1", "19a2", "19f1"})[0][2:] == ("started", 2, 3)
    step = dict(number=1, id="01", title="01: First", merged="2026-01-01T06:00:00Z", tests=5, main="passed",
                systems={"Mac": {"rss": [4000, 8000]}})
    files = [{"name": "a.deb", "download_count": 3}, {"name": "SHA256SUMS", "download_count": 9}]
    out = dict(tag_name="v0.1.0", published_at="2026-01-01T00:00:00Z", assets=files, draft=False, prerelease=False)
    now, entries = when("2026-01-02T00:00:00Z"), roadmap(text, {"01", "04a"})
    sizes = {"01: First": 100, "04a1: x": 300, "Plan 04: y": 100, "Repair <b>": 1}
    merged = [(when(step["merged"]), title, lines) for title, lines in sizes.items()]
    text, charts = page([step], merged, entries, [{**out, "draft": True}, out], now)
    assert "Weave 0.1.0**, since 1 January 2026, downloaded 3 times" in text and "100 %" in charts["works-dark"]
    assert "Mouse (KVM), 1 of 2 parts" in text and "Linux: not measured, Mac: 4.1 MB" in text
    assert "Out now" not in page([step], merged, entries, [], now)[0]
    assert "limit 8.2" in charts["memory-light"] != charts["memory-dark"] and "limit" not in charts["works-dark"]
    late = chart([("Windows", "", [(when("2026-01-09T00:00:00Z"), 1)], [])], when("2026-01-01T00:00:00Z"), when("2026-01-10T00:00:00Z"), "dark")
    assert ">measured since</text>" in late and ">9 January</text>" in late and "measured since" not in charts["memory-dark"]
    assert re.findall(r' r="([\d.]+)"', charts["road-light"]) == ["8.5", "17.0", "3.0"]
    assert written("\0a1\n\n3\t4\tx.rs\n9\t9\tCargo.lock\n-\t-\tb.png\n\0b2\n") == {"a1": 7, "b2": 0}
    assert STEP.match("19f3: Files")[1] == "19f3" and STEP.match("02b: x")[1] == "02b" and not STEP.match("Plan 19: x")
    windows = "| Total memory (working set), idle | 12336 KiB | <= 13312 KiB | ok |"
    assert budget(windows) == {"rss": [12336, 13312]}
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
    steps, merged = merged_steps(saved)
    entries = roadmap(Path("docs/plan/00-roadmap.md").read_text(), {s["id"] for s in steps})
    releases = json.loads(run("gh", "api", f"repos/{REPO}/releases"))
    text, charts = page(steps, merged, entries, releases, datetime.now(timezone.utc))
    (wiki / "Progress.md").write_text(text)
    for name, svg in charts.items():
        (wiki / "images" / f"progress-{name}.svg").write_text(svg)
    data.write_text(json.dumps({s["number"]: s for s in steps}, indent=1) + "\n")


if __name__ == "__main__":
    main()
