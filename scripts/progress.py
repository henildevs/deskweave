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
import textwrap
from datetime import datetime, timedelta, timezone
from pathlib import Path
from statistics import median
from urllib.parse import quote

REPO = "henildevs/deskweave"
AT_ONCE = 3
STEP = re.compile(r"^(\d\d[a-z]?\d*):")
# The CI jobs that measure each system. The job of the app was called "window" once.
JOBS = {
    "Linux": {"linux": "", "linux-tests": "service", "(window|app) \\(ubuntu.*": "app"},
    "Mac": {"macos-intel": "", "macos-tests": "service", "(window|app) \\(macos.*": "app", "mac-image": ""},
    "Windows": {"windows": "", "windows-tests": "service", "windows-(window|app)": "app"},
}
# A row that scripts/budget.sh or budget.ps1 writes: the name, the measured value and its limit.
ROW = re.compile(r"\| ([^|\n]+) \| (\d+)(?: (bytes|KiB|ms))? \| <= (\d+)")
# Every row is shown. These words make its name readable; a new row needs nothing here.
OLD = [("size", "Size, background part", "bytes"), ("rss", "Memory, at rest", "KiB"), ("cpu", "Processor time in 30 s, at rest", "ms")]
NAMES = [
    (r"`deskweaved` file size", "Size, background part"), (r"`deskweave` file size", "Size, command"),
    (r"Window: file size|`deskweave-ui` file size", "Size, app"), (r"`deskweaved` RSS after 10 s idle", "Memory, idle"),
    (r"Total memory \(working set\), window|Window: (total )?memory", "Memory, app"),
    (r"Own memory \(private\), window|Window: own memory", "Own memory, app"), (r"CPU time over 30 s, window", "Window: CPU time over 30 s, at rest"),
    (r"Total memory", "Memory"), (r" \([A-Za-z ]+\)", ""), (r"CPU time over (\d+) s", r"Processor time in \1 s"),
    (r"CPU time", "Processor time"), (r"^Window: (.)", lambda m: "App: " + m[1].lower()), (r"\bidle$", "at rest"), (r"[`<>]", ""),
]


def measurements(log):
    """{readable name: [value, limit, unit]} of every row in the log of a job."""
    found = {}
    for name, value, unit, limit in ROW.findall(log):
        for old, new in NAMES:
            name = re.sub(old, new, name)
        found["".join(c for c in name if c.isprintable()).strip()] = [int(value), int(limit), unit]
    return found


def passed(log):
    """How many different tests ran and passed. The same name twice counts once."""
    return len(set(re.findall(r"test (\S+)(?: - should panic)? \.\.\. ok", log)))


def run(*cmd, check=True):
    return subprocess.run(cmd, check=check, capture_output=True, text=True).stdout


def when(text):
    return datetime.fromisoformat(text.replace("Z", "+00:00"))


def clean(text):
    """Plain words: no markup, no links."""
    return re.sub(r"://|www\.", " ", re.sub(r"[^\w .,:()+/-]", "", text))[:90]


def code_at(commit):
    """How much there is to look after."""
    lines = run("git", "grep", "-c", "", commit, "--", "crates/*.rs", check=False).splitlines()
    libraries = run("git", "show", f"{commit}:Cargo.lock", check=False).count("\nsource = ")
    return {"lines": sum(int(line.rsplit(":", 1)[1]) for line in lines), "libraries": libraries}


def written(log):
    """{commit: lines added and taken away} from `git log --format=%x00%H --numstat`; not what a tool writes."""
    sizes = {}
    for block in log.split("\0")[1:]:
        commit, *files = block.split("\n")
        rows = [f.split("\t") for f in files if f and not f.endswith((".lock", ".svg", "LICENSE"))]
        sizes[commit] = sum(int(plus) + int(minus) for plus, minus, _ in rows if plus != "-")
    return sizes


def measured(runs):
    """{system: {"rows": ..., "tests": {part: number}, "log": address}} from the newest of these runs that has each job.

    Logs at GitHub can have holes. So tests are counted in two runs, and the larger number is taken.
    """
    found, seen = {}, []
    for each in runs[:8]:  # a job that did not run in the newest 8 runs was not needed
        for job in json.loads(run("gh", "api", f"repos/{REPO}/actions/runs/{each['id']}/jobs?per_page=100"))["jobs"]:
            for system, names in JOBS.items():
                known = next((n for n in names if re.fullmatch(n, job["name"])), None)
                if known is None or job["conclusion"] != "success" or seen.count((system, known)) > bool(names[known]):
                    continue
                seen.append((system, known))
                log = run("gh", "run", "view", "-R", REPO, "--job", str(job["id"]), "--log")
                one = found.setdefault(system, {"rows": {}, "tests": {}, "log": ""})
                one["rows"] = {**measurements(log), **one["rows"]}
                if (part := names[known]) and (count := passed(log)):  # a log without any test says nothing
                    one["tests"][part] = max(count, one["tests"].get(part, 0))
                if not names[known]:
                    one["log"] = one["log"] or f"https://github.com/{REPO}/actions/runs/{each['id']}/job/{job['id']}"
    return found


def measured_for(commit, branch, age):
    """What the checks of a step measured, or None as long as they still run."""
    path = f"repos/{REPO}/actions/workflows/ci.yml/runs?branch=main&head_sha={commit}"
    runs = [r for r in json.loads(run("gh", "api", path))["workflow_runs"] if r["status"] == "completed"]
    if not runs and age < timedelta(days=1):
        return None
    # After a merge main does not repeat what passed in the pull request, so the numbers may be there.
    path = f"repos/{REPO}/actions/workflows/ci.yml/runs?event=pull_request&per_page=100&branch={quote(branch)}"
    asked = json.loads(run("gh", "api", path))["workflow_runs"]
    return measured(runs[:1] + [r for r in asked if (r["head_repository"] or {}).get("full_name") == REPO])


def merged_steps(saved, now):
    """The steps, and (when, title, lines) of each change of any kind that was merged."""
    fields = "number,title,createdAt,mergedAt,mergeCommit,isCrossRepository,headRefName"
    prs = json.loads(run("gh", "pr", "list", "-R", REPO, "--state", "merged", "--base", "main",
                         "-L", "9999", "--json", fields))
    ours = {pr["number"]: pr for pr in sorted(prs, key=lambda p: p["mergedAt"])
            if not pr["isCrossRepository"] and STEP.match(pr["title"])}
    if lost := set(saved) - {str(n) for n in ours}:
        sys.exit(f"saved steps that GitHub does not name any more: {sorted(lost)}")  # rather an old page than a wrong one
    # A step costs about 50 questions, and GitHub allows 1000 an hour. If the saved numbers are ever lost,
    # each run asks for the newest steps that are missing, until all are there again.
    waiting = [n for n in reversed(ours) if not saved.get(str(n), {}).get("asked")][:AT_ONCE]
    steps = []
    for number, pr in ours.items():
        step, commit = saved.get(str(number), {}), pr["mergeCommit"]["oid"]
        if old := step.pop("budget", None):  # early steps saved three rows of Linux
            rows = {name: [*old[key], unit] for key, name, unit in OLD if key in old}
            step["systems"] = {"Linux": {"rows": rows, "tests": {}, "log": ""}}
        step.setdefault("systems", {})
        age = now - when(pr["mergedAt"])
        if age > timedelta(days=80):  # GitHub deletes logs after 90 days; what was saved stays
            step["asked"] = True
        elif number in waiting:
            try:
                new = measured_for(commit, pr["headRefName"], age)
            except subprocess.CalledProcessError as error:
                print(f"step {number} has to wait: {error.stderr or error}", file=sys.stderr)
                new = None
            for system, one in (new or {}).items():
                old = step["systems"].get(system, {"rows": {}, "tests": {}, "log": ""})
                step["systems"][system] = {"rows": old["rows"] | one["rows"], "tests": old["tests"] | one["tests"], "log": one["log"] or old["log"]}
            if new is not None:
                step["asked"] = True
        hours = (when(pr["mergedAt"]) - when(pr["createdAt"])).total_seconds() / 3600
        step.update(number=number, id=STEP.match(pr["title"])[1], merged=pr["mergedAt"], hours=round(hours, 1), **code_at(commit))
        for old in ("title", "opened", "tests", "main"):
            step.pop(old, None)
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
    # A part that is done belongs to the row of its number; one that is not has its own.
    own, numbers = {i for i, _, state, *_ in entries if state != "done"}, {i[:2] for i, *_ in entries}
    cells = {}
    for t, title, lines in merged:
        match = re.match(r"(?:Plan )?((\d\d)[a-z]?)\d*:", title)
        row = "" if not match else match[1] if match[1] in own else match[2] if match[2] in numbers else ""
        cells[row, t.date()] = cells.get((row, t.date()), 0) + lines
    rows = []
    for i, title, state, ready, parts in entries:
        row = i if i in own else i[:2]
        if row not in [r[0] for r in rows] and any((row, d) in cells for d in days):
            title = textwrap.shorten(re.split(r"[,(]", title)[0], 32, placeholder="...")
            rows.append((row, title, f"{ready} of {parts} parts" if state == "started" else "built" if state == "done" else state))
    rows.append(("", "Checks, documents, repairs", ""))
    most = max([lines for (_, d), lines in cells.items() if d in days] + [1])
    first, last, top, step = 270, 770, 52, 38
    high = top + len(rows) * step + 8
    out = [f'<rect width="900" height="{high}" rx="14" fill="{back}"/>']
    out.append(words(18, 30, "The bigger, the more was written", soft, 13))
    at = {d: first + (n + .5) * (last - first) / len(days) for n, d in enumerate(days)}
    out += [words(x, 30, f"{d:%-d %b}", soft, 13, 'text-anchor="middle"') for d, x in list(at.items())[::-1][::2 if len(days) > 9 else 1]]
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


def shown(value, unit):
    """For people: 5409312 bytes is "5.4 MB"."""
    size = value * {"bytes": 1, "KiB": 1024}.get(unit, 0)
    if size:
        return f"{size / 1e6:.1f} MB" if size >= 1e6 else f"{size / 1e3:.0f} KB"
    return f"{value:,.0f} {unit}".strip()


def trend(points):
    """The change over the last 10 steps, or over all if there are fewer."""
    if len(points) < 2:
        return ""
    steps = min(10, len(points) - 1)
    before, now = points[-1 - steps][1], points[-1][1]
    if now == before or before and not round(100 * (now - before) / before):
        return "steady"
    change = f"{100 * (now - before) / before:+.0f} %" if before else "from 0"
    return f"{change} in {steps} step{'s' * (steps > 1)}"


def line_of(points, start, end, box, most):
    """The way of a stepped line in a box (left, right, base, height), and the height of its end."""
    left, right, base, high = box
    span = max((end - start).total_seconds(), 1)
    at = [(left + max((t - start).total_seconds(), 0) / span * (right - left), base - v / most * high) for t, v in points]
    way = f"M{at[0][0]:.1f} {at[0][1]:.1f}" + "".join(f"H{x:.1f}V{y:.1f}" for x, y in at[1:]) + f"H{right:.1f}"
    return way, at[0][0], at[-1][1]


def chart(tiles, start, end, mode, same=True):
    """Three tiles beside each other: (title, [(label, number, points)]), the largest line first.

    Each line ends at its number. All tiles share one scale if they show the same thing.
    """
    ink, soft, back, line = COLORS[mode]
    high, gap = 196, 16
    width = (900 - gap * (len(tiles) - 1)) / len(tiles)
    tallest = [max([v for *_, points in series for _, v in points] + [0]) or 1 for _, series in tiles]
    out = []
    for k, (title, series) in enumerate(tiles):
        left = k * (width + gap) + 18
        right, base = left + width - 122, high - 34
        series = [each for each in series if each[2]]
        out += [f'<rect x="{left - 18:.1f}" width="{width:.1f}" height="{high}" rx="14" fill="{back}"/>',
                words(left, 29, title, ink, 15, 'font-weight="700"'),
                words(left, base + 20, f"{start:%-d %b}", soft, 12), words(right, base + 20, f"{end:%-d %b}", soft, 12, 'text-anchor="end"')]
        if not series:
            out.append(words(left, base - 30, "not measured now", soft, 13))
            continue
        if way := trend(series[0][2]):
            out.append(words(left + width - 36, 29, way, soft, 12, 'text-anchor="end"'))
        begin, under = right, None
        for n, (label, number, points) in enumerate(series):
            way, first, y = line_of(points, start, end, (left, right, base, 104), max(tallest) if same else tallest[k])
            begin = min(begin, first)
            color = line if n == 0 else ink
            out += [f'<path d="{way}V{base}H{first:.1f}Z" fill="{line}" fill-opacity=".18"/>',
                    f'<path d="{way}" fill="none" stroke="{color}" stroke-width="2" stroke-linejoin="round"/>',
                    f'<circle cx="{right:.1f}" cy="{y:.1f}" r="4" fill="{color}"/>']
            y = max(y, under + 32) if under else min(y, base - 34 * (len(series) - 1) - 8)
            out += [words(right + 11, y + 4, number, ink, 16, 'font-weight="700"'), words(right + 11, y + 18, label, soft, 12)]
            under = y
        if begin - left > 100:  # an empty start would look like a mistake
            out += [f'<line x1="{left}" x2="{begin:.1f}" y1="{base}" y2="{base}" stroke="{soft}" stroke-opacity=".5"/>',
                    words((left + begin) / 2, base - 26, "measured since", soft, 12, 'text-anchor="middle"'),
                    words((left + begin) / 2, base - 10, f"{min(p[0][0] for *_, p in series):%-d %B}", soft, 12, 'text-anchor="middle"')]
    return drawing(900, high, "Weave in numbers", out)


SHORT = [(r"^(clipboard|files|notifications) (?:for|of) a device that is away$", r"\1 on, device away"),
         (r"^a connected computer may control this one$", "may be controlled"), (r"^this one may control a connected.*", "may control a neighbour"),
         (r"with the daemon", "with background part")]


def blocks(rows):
    """[(title, [(name, [(label, row or None)])])]: "Memory, at rest" is the row "At rest" in the column "Memory"."""
    parts, cells = {"Size": [], "App": [], "Other": []}, {}

    def first_up(text):
        for old, new in SHORT:
            text = re.sub(old, new, text)
        return text[:1].upper() + text[1:]

    for row in rows:
        what, _, where = row[0].partition(", ")
        if what.startswith("App: "):
            parts["App"].append((first_up(row[0][5:]), row))
        elif where == "app" and what != "Size":
            parts["App"].insert(sum(", app" in r[0] for _, r in parts["App"]), (what, row))
        elif what == "Size" or not where:
            parts["Size" if what == "Size" else "Other"].append((first_up(where or what), row))
        else:
            cells.setdefault(first_up(where), {})[what] = row
    found = [(title, [("", some[n:n + 3]) for n in range(0, len(some), 3)]) for title, some in parts.items() if some]
    columns = sorted({what for row in cells.values() for what in row})
    for n in range(0, len(columns), 3):
        some = [(name, [(what, row.get(what)) for what in columns[n:n + 3]]) for name, row in sorted(cells.items(), key=lambda c: (c[0] != "At rest", c[0]))]
        found.insert(bool(parts["Size"]) + n // 3, ("Background part", some))
    return found


def table(rows, start, end, mode):
    """Every measurement of one system. All charts are drawn against their limit, so they can be compared."""
    ink, soft, back, line = COLORS[mode]
    places, y = (240, 462, 684), 58
    out = [f'<path d="M18 22.5h24" stroke="{soft}" stroke-dasharray="3 2"/>',
           words(50, 27, "is the limit. Percent: the change in 10 steps, or since the first measurement.", soft, 12)]
    for title, lines in blocks(rows):
        grid = any(name for name, _ in lines)
        out.append(words(18, y + 12, title, ink, 15, 'font-weight="700"'))
        if grid:
            out += [words(x, y + 12, label, soft, 12) for x, (label, _) in zip(places, lines[0][1])]
            y += 24
        for name, cells in lines:
            y += 0 if grid else 18
            wrapped = textwrap.wrap(name, 31, max_lines=2, placeholder="...")
            out += [words(18, y + 20 - 8 * (len(wrapped) - 1) + 16 * n, part, ink, 13) for n, part in enumerate(wrapped)]
            for x, (label, row) in zip(places, cells):
                if not grid:
                    out.append(words(x, y - 6, textwrap.shorten(label, 38, placeholder="..."), soft, 12))
                if not row:
                    continue
                _, points, limit, unit = row
                most = max([limit, 1, *(v for _, v in points)])
                way, x_start, y_end = line_of(points, start, end, (x, x + 84, y + 30, 26), most)
                high = y + 30 - limit / most * 26
                change = re.sub(" in .*|steady", "", trend(points))
                out += [f'<path d="M{x} {high:.1f}h84" stroke="{soft}" stroke-dasharray="3 2"/>',
                        f'<path d="{way}V{y + 30}H{x_start:.1f}Z" fill="{line}" fill-opacity=".25"/>',
                        f'<path d="{way}" fill="none" stroke="{line}" stroke-width="1.5"/>',
                        f'<circle cx="{x + 84}" cy="{y_end:.1f}" r="2.5" fill="{line}"/>',
                        words(x + 96, y + 14, shown(points[-1][1], unit), ink, 14, 'font-weight="700"'),
                        words(x + 96, y + 30, f"of {shown(limit, unit)}" + f", {change}" * bool(change), soft, 12)]
            y += 46
        y += 16
    return drawing(900, y, "Every measurement", [f'<rect width="900" height="{y}" rx="14" fill="{back}"/>', *out])


def history(steps, system, names, field="rows"):
    """[(when, sum of these values)]. A value that a step did not measure is still the one before."""
    known, points = {}, []
    for s in steps:
        values = s["systems"].get(system, {}).get(field, {})
        new = {n: values[n][0] if field == "rows" else values[n] for n in names if n in values}
        known.update(new)
        if new and len(known) == len(names):
            points.append((when(s["merged"]), sum(known.values())))
    return points


def fold(title, *inside):
    return ["<details><summary>" + title + "</summary>", "", *inside, "", "</details>"]


def page(steps, merged, entries, releases, now):
    site, start = f"https://github.com/{REPO}", when(steps[0]["merged"])
    done = sum(state == "done" for _, _, state, *_ in entries)
    here = " and ".join(f"{title}, {ready} of {parts} parts" for _, title, state, ready, parts in entries if state == "started")

    def recent(system, field):  # what has not been measured for 10 steps is no number of today
        return {name: value for s in steps[-10:] for name, value in s["systems"].get(system, {}).get(field, {}).items()}

    def lines(system, unit, field, *wanted):
        found = [(label, history(steps, system, names, field)) for label, names in wanted if set(names) <= set(recent(system, field))]
        return [(label, shown(points[-1][1], unit) if points else "", points) for label, points in found]

    base, app = "Size, background part", "Size, app"
    tiles = {
        "size": [(s, lines(s, "bytes", "rows", ("everything", [base, app, "Size, command"]), ("background", [base]))) for s in JOBS],
        "memory": [(s, lines(s, "KiB", "rows", ("app open", ["Memory, at rest", "Memory, app"]), ("app closed", ["Memory, at rest"]))) for s in JOBS],
        "tests": [(s, lines(s, "", "tests", ("passed", ["service", "app"]))) for s in JOBS],
    }
    times = [when(s["merged"]) for s in steps]
    hours = [(t, median(s["hours"] for s in steps[max(0, n - 9):n + 1])) for n, (t, s) in enumerate(zip(times, steps))]
    grows = [("Lines of code", [("with tests", f"{steps[-1]['lines']:,}", [(t, s["lines"]) for t, s in zip(times, steps)])]),
             ("Libraries of others", [("on all systems", str(steps[-1]["libraries"]), [(t, s["libraries"]) for t, s in zip(times, steps)])]),
             ("Time to merge", [("last 10 steps", f"{hours[-1][1]:.1f} h", hours)])]
    drawn = {f"{name}-{mode}": chart(three, start, now, mode) for name, three in tiles.items() for mode in COLORS}
    drawn |= {f"grows-{mode}": chart(grows, start, now, mode, same=False) for mode in COLORS}
    drawn |= {f"road-{mode}": road(entries, merged, now, mode) for mode in COLORS}

    def picture(name, said=""):
        said = said or "; ".join(f"{title}: " + ", ".join(f"{number} {label}" for label, number, _ in series)
                                 for title, series in (tiles | {"grows": grows})[name])
        return ('<picture><source media="(prefers-color-scheme: dark)" '
                f'srcset="images/progress-{name}-dark.svg"><img alt="{html.escape(said)}" '
                f'src="images/progress-{name}-light.svg" width="100%"></picture>')

    every, logs = [], []
    for system in JOBS:
        names = recent(system, "rows")
        log = next((s["systems"][system]["log"] for s in reversed(steps[-10:]) if s["systems"].get(system, {}).get("log")), "")
        if not names:
            continue
        rows = [(name, history(steps, system, [name]), limit, unit) for name, (_, limit, unit) in sorted(names.items())]
        drawn |= {f"every-{system.lower()}-{mode}": table(rows, start, now, mode) for mode in COLORS}
        said = "; ".join(f"{name}: {shown(points[-1][1], unit)} of {shown(limit, unit)}" for name, points, limit, unit in rows)
        every += [*fold(f"All {len(rows)} measurements on {system}", picture(f"every-{system.lower()}", said)), ""]
        logs += [f"[{system}]({log})"] if log else []

    out = next((r for r in releases if not r["draft"] and not r["prerelease"]), None)
    count = sum(a["download_count"] for a in out["assets"] if a["name"] != "SHA256SUMS") if out else 0
    text = [
        "<!-- Written by scripts/progress.py. Changes made here are lost. -->",
        "",
        '<picture><source media="(prefers-color-scheme: dark)" srcset="images/numbers-dark.svg">'
        '<img alt="In numbers" src="images/numbers-light.svg" width="100%"></picture>',
        "",
        *([f"**Out now: Weave {clean(out['tag_name']).removeprefix('v')}**, since {when(out['published_at']):%-d %B %Y}. "
           f"[Get it]({site}/releases/latest)", ""] if out else []),
        "## Are we on the road?", "",
        f"**{done} of {len(entries)} milestones are built.** Now: {here or 'nothing is started'}. [The whole road](Roadmap)", "",
        picture("road", "Work on each milestone, day by day"), "",
        *fold("How to read this",
              "- The dots wander down to the right as long as the work follows the road.",
              "- A bigger dot means more lines that went in that day. Lines are not effort: a hard repair can be one line.",
              "- Grey dots are work that belongs to no milestone.",
              "- \"Built\" means: in the program, and all checks passed. What people have tried by hand is in "
              "[Workflow](Workflow#tried-by-hand)."), "",
        "## Are we still light?", "",
        "**Size**", "", picture("size"), "",
        "**Memory**", "", picture("memory"), "",
        *every,
        *fold("How this is measured",
              "- By the checks of each step, on fresh computers at GitHub, not on computers that people use. The Mac there has an Intel chip.",
              "- \"Background\" is the part that always runs. \"Everything\" is that, the app and the command.",
              "- \"App open\" adds two measurements, the background part and the app. Pages that both share count twice.",
              "- Each system counts memory in its own way. Compare a system with its own past, not with the others.",
              "- \"Own memory\" leaves out what a program shares with others.",
              "- Processor time comes in small steps, on Linux 10 ms. 0 ms means less than one of them.",
              "- A change over a limit does not go in. We have raised limits when a feature was worth it; that is a decision, never an accident.",
              f"- The newest logs, for people with an account at GitHub: {', '.join(logs) or 'none yet'}."), "",
        "## Does it still work?", "",
        "**Tests that ran and passed**", "", picture("tests"), "",
        *fold("How this is counted",
              "- Different tests that really ran on that system, read from the logs. A change goes in only if all of them pass.",
              "- A log can lose pieces. So two runs are read, and the larger number is taken.",
              "- Tests cannot replace people: real mice, screens and networks are tried by hand."), "",
        "## Are we growing too fast?", "", picture("grows"), "",
        *fold("What this means",
              "- More code and more libraries mean more to look after. If they grow without a new feature, something is wrong.",
              "- The lines include tests, comments and empty lines. The libraries include those that are only used to build or to test.",
              "- The time is the median from the opened to the merged pull request.",
              *([f"- The files of {clean(out['tag_name']).removeprefix('v')} were downloaded {count} times, our own trials included."] if out else [])), "",
        f"<sub>Written by itself on {now:%-d %B %Y, %H:%M} UTC, after every run of the checks. "
        f"[How]({site}/blob/main/scripts/progress.py) · [All changes]({site}/pulls?q=is%3Apr+is%3Amerged)</sub>",
    ]
    return "\n".join(text) + "\n", drawn


def self_test():
    text = "### 01 First\nx\n### 04 Mouse (KVM)\nParts: 04a, 04b\n### 05 Later\n"
    entries = roadmap(text, {"01", "04a"})
    assert [e[2] for e in entries] == ["done", "started", "open"]
    assert roadmap(text, {"01", "04a", "04b"})[1] == ("04", "Mouse (KVM)", "done", 2, 2)
    assert roadmap("### 19 W\nParts: 19a, 19f1, 19f2\n", {"19a1", "19a2", "19f1"})[0][2:] == ("started", 2, 3)
    assert STEP.match("19f3: Files")[1] == "19f3" and STEP.match("02b: x")[1] == "02b" and not STEP.match("Plan 19: x")
    assert "<" not in clean("01: <img src=x> [a](http://b) | c") and "|" not in clean("a | b") and "www." not in clean("ww<w.a.b")

    log = ("| `deskweaved` RSS after 10 s idle | 5912 KiB | <= 7168 KiB | ok |\n| `deskweaved` file size | 5 bytes | <= 9 bytes | ok |\n"
           "| Window: memory (PSS) | 20 KiB | <= 30 KiB | ok |\n| Window: wakeups over 10 s, at rest | 3 | <= 5 | ok |\n"
           "test a::b ... ok\ntest a::b ... ok\ntest c - should panic ... ok\ntest d ... FAILED\n")
    windows = ("| Total memory (working set), idle | 12336 KiB | <= 13312 KiB | ok |\n| `deskweave-ui` file size | 7 bytes | <= 8 bytes | ok |\n"
               "| Total memory (working set), window | 9 KiB | <= 10 KiB | ok |\n| CPU time over 30 s, icon off | 0 ms | <= 20 ms | ok |")
    assert measurements(log) == {"Memory, at rest": [5912, 7168, "KiB"], "Size, background part": [5, 9, "bytes"],
                                 "Memory, app": [20, 30, "KiB"], "App: wakeups over 10 s, at rest": [3, 5, ""]}
    assert measurements(windows) == {"Memory, at rest": [12336, 13312, "KiB"], "Size, app": [7, 8, "bytes"],
                                     "Memory, app": [9, 10, "KiB"], "Processor time in 30 s, icon off": [0, 20, "ms"]}
    assert passed(log) == 2
    assert written("\0a1\n\n3\t4\tx.rs\n9\t9\tCargo.lock\n9\t9\ta.svg\n9\t9\tLICENSE\n-\t-\tb.png\n\0b2\n") == {"a1": 7, "b2": 0}
    assert (shown(5409312, "bytes"), shown(3000, "bytes"), shown(7000, "KiB"), shown(0, "ms"), shown(1025, "")) == (
        "5.4 MB", "3 KB", "7.2 MB", "0 ms", "1,025")
    assert trend([(0, 1), (1, 100)] + [(n, 110) for n in range(10)]) == "+10 % in 10 steps"
    assert (trend([(0, 5), (1, 5)]), trend([(0, 4), (1, 2)]), trend([(0, 0), (1, 9)]), trend([(0, 0), (1, 0)])) == (
        "steady", "-50 % in 1 step", "from 0 in 1 step", "steady")
    # Each measurement has one place in the grid, and a new kind gets one, too.
    names = ["Size, app", "Memory, app", "Own memory, app", "App: a", "App: b", "Memory, at rest", "Own memory, at rest", "Memory, icon off",
             "Time, at rest", "Wakeups, at rest", "Memory, files for a device that is away", "New"]
    places = [(title, [(name, [(label, row and row[0]) for label, row in cells]) for name, cells in lines]) for title, lines in blocks([(n,) for n in names])]
    assert sorted(row for _, lines in places for _, cells in lines for _, row in cells if row) == sorted(names)
    assert [title for title, _ in places] == ["Size", "Background part", "Background part", "App", "Other"]
    assert places[1][1] == [("At rest", [(what, f"{what}, at rest") for what in ("Memory", "Own memory", "Time")]),
                            ("Files on, device away", [("Memory", "Memory, files for a device that is away"), ("Own memory", None), ("Time", None)]),
                            ("Icon off", [("Memory", "Memory, icon off"), ("Own memory", None), ("Time", None)])]
    assert places[2][1][0] == ("At rest", [("Wakeups", "Wakeups, at rest")]) and places[3][1][0][1][1] == ("Own memory", "Own memory, app")
    day = when("2026-01-01T00:00:00Z")
    over = table([("Memory, app", [(day, 5), (day + timedelta(days=1), 30)], 10, "KiB")], day, day + timedelta(days=1), "dark")
    half = table([("Memory, app", [(day, 5)], 10, "KiB")], day, day + timedelta(days=1), "dark")
    assert 'cy="93.0"' in half  # 5 of 10 is half as high as the limit
    assert "of 10 KB, +500 %" in over and '<path d="M240 ' in over
    # A job that is called differently now would be missing without a word.
    jobs = re.findall(r"^  ([\w-]+):$", (Path(__file__).resolve().parents[1] / ".github/workflows/ci.yml").read_text(), flags=re.M)
    for name in (name.split(" ")[0] for names in JOBS.values() for name in names):
        assert any(re.fullmatch(name, job) for job in jobs), f"no job {name} in ci.yml"

    # From GitHub's answers to the saved steps, with a made-up GitHub.
    def pull(n, title, fork=False):
        return dict(number=n, title=title, createdAt=f"2026-01-0{n}T00:00:00Z", mergedAt=f"2026-01-0{n}T06:00:00Z", headRefName="b",
                    isCrossRepository=fork, mergeCommit={"oid": f"c{n}"})

    def ran(number, name, repo=REPO):
        return dict(id=number, status="completed", head_repository={"full_name": repo})

    def job(number, name, conclusion="success"):
        return {"id": number, "name": name, "conclusion": conclusion}

    answers = [
        ("pr list", [pull(1, "01: a"), pull(2, "02: b", fork=True), pull(3, "03: c"), pull(4, "Repair"), pull(5, "05: d")]),
        ("head_sha=c5", {"workflow_runs": [dict(ran(9, "main"), status="in_progress")]}),
        ("branch=main", {"workflow_runs": [ran(9, "main")]}),
        ("event=pull_request", {"workflow_runs": [ran(2, "a stranger's", "x/y"), *(ran(n, "ours") for n in (1, 5, 6, 7, 7, 7, 8))]}),
        ("runs/9/jobs", {"jobs": [job(90, "linux", "failure"), job(91, "windows")]}),
        ("runs/2/jobs", {"jobs": [job(20, "macos-intel")]}),
        ("runs/1/jobs", {"jobs": [job(10, "linux"), job(11, "windows"), job(12, "app (ubuntu-24.04)"), job(13, "minimal"),
                                  job(14, "linux-tests"), job(15, "windows-tests")]}),
        ("runs/5/jobs", {"jobs": [job(50, "window (ubuntu-22.04)"), job(51, "linux")]}),
        ("runs/6/jobs", {"jobs": [job(60, "app (ubuntu-24.04)")]}), ("runs/7/jobs", {"jobs": []}),
        ("runs/8/jobs", {"jobs": [job(80, "windows-tests")]}),
    ]
    logs = {"10": log, "12": log, "15": "test w ... ok\n", "50": log.replace("20 KiB", "99 KiB").replace("test c", ""), "51": windows, "60": log + "test g ... ok\ntest h ... ok\n", "80": "test w ... ok\ntest v ... ok\n", "91": windows, "11": log, "13": log, "14": "nothing", "20": log, "90": log}

    def fake(*cmd, check=True):
        if "--log" in cmd:
            if cmd[-2] not in logs:
                raise subprocess.CalledProcessError(1, "gh", stderr="gone")
            return logs[cmd[-2]]
        if cmd[0] == "git":
            return {"log": "\0c1\n\n1\t1\ta.rs\n\0c4\n\n5\t0\tb\n", "grep": "c1:a.rs:7\nc1:b.rs:3\n", "show": "[[package]]\nname = 1\n" + "[[package]]\nsource = 2\n" * 4}[cmd[1]]
        return json.dumps(next(answer for part, answer in answers if part in " ".join(cmd)))

    global run
    real, run = run, fake
    try:
        saved = {"3": {"budget": {"rss": [1, 2]}, "title": "x", "main": "failed"}}
        steps, merged = merged_steps(saved, when("2026-01-05T09:00:00Z"))
        again, _ = merged_steps({str(s["number"]): dict(s, systems={}) for s in steps}, when("2026-01-05T09:00:00Z"))
        half = {"rows": {"Size, command": [1, 2, "bytes"]}, "tests": {"service": 9}, "log": "L"}
        joined, _ = merged_steps({"1": {"systems": {"Linux": half, "Mac": half}}}, when("2026-01-05T09:00:00Z"))
        try:
            merged_steps({"77": {}}, now=when("2026-01-05T09:00:00Z"))
            raise AssertionError("a saved step is gone without a word")
        except SystemExit as stop:
            assert "77" in str(stop)
        forgotten, _ = merged_steps({"3": {"budget": {"rss": [1, 2]}}}, when("2026-06-01T00:00:00Z"))
        # Seven steps are missing: the newest are asked first. One without a run on main waits a day, a lost log stops nothing.
        answers[0] = ("pr list", [pull(n, f"0{n}: x") for n in range(1, 8)])
        answers[1] = ("head_sha=c5", {"workflow_runs": []})
        few, _ = merged_steps({}, when("2026-01-07T09:00:00Z"))
        later, _ = merged_steps({str(s["number"]): dict(s) for s in few}, when("2026-01-20T00:00:00Z"))
        early, _ = merged_steps({"6": {"asked": True}, "7": {"asked": True}}, when("2026-01-05T09:00:00Z"))
        logs.pop("10")
        broken, _ = merged_steps({}, when("2026-01-07T09:00:00Z"))
    finally:
        run = real
    assert [[s["number"] for s in some if s.get("asked")] for some in (few, later, early, broken)] == [
        [5, 6, 7], [2, 3, 4, 5, 6, 7], [3, 4, 6, 7], []]
    one = joined[0]["systems"]
    assert one["Mac"] == half and one["Linux"]["tests"] == {"service": 9, "app": 2} and len(one["Linux"]["rows"]) == 5
    assert [s["id"] for s in steps] == ["01", "03", "05"] and [m[2] for m in merged] == [2, 0, 0, 5, 0]
    first, third, last = steps
    assert (first["hours"], first["lines"], first["libraries"], first["asked"]) == (6, 10, 4, True)
    assert first["systems"]["Linux"]["rows"] == measurements(log) and first["systems"]["Linux"]["tests"] == {"app": 2}
    assert first["systems"]["Windows"]["rows"] == measurements(windows) and first["systems"]["Windows"]["tests"] == {"service": 2}
    assert "Mac" not in first["systems"] and "/runs/1/job/10" in first["systems"]["Linux"]["log"]
    assert not {"title", "main", "budget"} & set(third) and "asked" not in last  # its checks still run
    assert again[0]["systems"] == {}  # what is there is not asked for again
    assert [s["systems"] for s in forgotten] == [{}, {"Linux": {"rows": {"Memory, at rest": [1, 2, "KiB"]}, "tests": {}, "log": ""}}, {}]

    # A value that a step did not measure is still the one before.
    size = ["Size, background part", "Size, app"]
    some = [dict(first, merged=f"2026-01-0{n}T00:00:00Z", systems={"Linux": {"rows": rows, "tests": {}, "log": ""}}) for n, rows in enumerate(
        ({size[0]: [5, 9, ""]}, {size[1]: [2, 9, ""]}, {}, {size[0]: [6, 9, ""]}), 1)]
    assert [v for _, v in history(some, "Linux", size)] == [7, 8]

    now = when("2026-01-20T00:00:00Z")
    out = dict(tag_name="v0.1.0", published_at="2026-01-01T00:00:00Z", draft=False, prerelease=False,
               assets=[{"name": "a.deb", "download_count": 3}, {"name": "SHA256SUMS", "download_count": 9}])
    others = [{**out, "tag_name": "v9", "draft": True}, {**out, "tag_name": "v8", "prerelease": True}]
    text, charts = page(steps, merged, entries, [*others, out], now)
    assert "Weave 0.1.0**, since 1 January 2026" in text and "0.1.0 were downloaded 3 times" in text
    assert "1 of 3 milestones are built.** Now: Mouse (KVM), 1 of 2 parts" in text and "not measured now" in charts["size-dark"]
    assert "All 4 measurements on Linux" in text and "measurements on Mac" not in text
    assert "Out now" not in page(steps, merged, entries, others, now)[0]
    assert all(f'images/progress-{name}.svg"' in text for name in charts) and charts["memory-light"] != charts["memory-dark"]
    assert all(svg.startswith("<svg") and svg.endswith("</svg>\n") for svg in charts.values())

    # Known values in, the right sums out. A row that nobody measures any more leaves the page.
    def step(n, rows, **more):
        one = {"rows": {name: [value * 10**6, 10**9, "bytes"] for name, value in rows.items()}, "tests": {"service": 5, "app": 2}, "log": f"L{n}"}
        return dict(dict(number=n, id="01", merged=f"2026-01-{n:02}T00:00:00Z", hours=n, lines=n, libraries=n, systems={"Linux": one}), **more)

    parts = {"Size, background part": 5, "Size, app": 10, "Size, command": 1, "Memory, at rest": 7, "Memory, app": 14, "<b>": 1}
    text, _ = page([step(n, parts) for n in range(1, 13)], merged, entries, [], now)
    assert "Linux: 16.0 MB everything, 5.0 MB background; Mac: ; Windows: " in text and "Linux: 7 passed" in text and "[Linux](L12)" in text
    assert re.search(r'alt="Linux: 21504.0 MB app open, 7168.0 MB app closed', text) and "<b>:" not in text and "&lt;b&gt;: 1.0 MB" in text
    assert [v for _, v in history([step(1, parts)], "Linux", ["Memory, at rest", "Memory, app"])] == [21 * 10**6]
    assert "7.5 h last 10 steps" in text
    gone = [step(1, parts), *(step(n, {"Size, background part": 5}) for n in range(2, 13)), step(13, {}, systems={})]
    text, _ = page(gone, merged, entries, [], now)
    assert "Linux: 5.0 MB background" in text and "everything," not in text and "All 1 measurements on Linux" in text
    assert "logs" in page([step(1, {}, systems={})], merged, entries, [], now)[0]
    late = chart([("x", [("y", "1", [(when("2026-01-09T00:00:00Z"), 1)])])], when("2026-01-01T00:00:00Z"), when("2026-01-10T00:00:00Z"), "dark")
    assert ">measured since</text>" in late and ">9 January</text>" in late

    later = [("18a", "First, x", "done", 1, 1), ("18b", "A <b> title that is far too long for its row", "open", 0, 1)]
    work = [(when("2025-12-01T00:00:00Z"), "18a: long ago", 9999), (now, "18a1: x", 100), (now, "Plan 18b: y", 25), (now, "77: z", 0)]
    drawn = road(later, work, now, "dark")
    assert re.findall(r' r="([\d.]+)"', drawn) == ["17.0", "8.5", "3.0"]
    assert ">First</text>" in drawn and "A &lt;b&gt; title that is far too..." in drawn and drawn.count(" Jan</text>") == 7
    print("ok")


def main():
    if sys.argv[1:] == ["--self-test"]:
        return self_test()
    wiki = Path(sys.argv[1])
    data = wiki / "progress.json"
    saved = json.loads(data.read_text()) if data.exists() else {}
    now = datetime.now(timezone.utc)
    steps, merged = merged_steps(saved, now)
    entries = roadmap(Path("docs/plan/00-roadmap.md").read_text(), {s["id"] for s in steps})
    releases = json.loads(run("gh", "api", f"repos/{REPO}/releases"))
    text, charts = page(steps, merged, entries, releases, now)
    (wiki / "Progress.md").write_text(text)
    for name, svg in charts.items():
        (wiki / "images" / f"progress-{name}.svg").write_text(svg)
    data.write_text(json.dumps({s["number"]: s for s in steps}, indent=1) + "\n")


if __name__ == "__main__":
    main()
