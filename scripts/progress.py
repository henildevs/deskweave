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

REPO = "withweave/weave"
AT_ONCE = 3
KEPT = timedelta(days=80)  # GitHub deletes logs after 90 days; what was saved stays
LATELY = 10
# "19f3: ...", "22a and 22b: ...", "19h1, 19h2: ...", "21d steps 2 and 3: ...", "04e, part 3: ...", and all that with "Plan " before it.
PART = r"\d\d[a-z]?\d*"
TITLE = re.compile(rf"(Plan )?({PART}(?:(?:, | and ){PART})*)(?:,? (?:step|part)s? \d+(?:(?:, | and )\d+)*)?:")
# The CI jobs that measure each system. The job of the app was called "window" once.
JOBS = {
    "Linux": {"linux": "", "linux-tests": "service", "(window|app) \\(ubuntu.*": "app"},
    "Mac": {"macos-intel": "", "macos-tests": "service", "(window|app) \\(macos.*": "app", "mac-image": "", "mac-media": ""},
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


def built(title):
    """The parts of the roadmap that this change has built, by its title. A plan alone builds nothing."""
    match = TITLE.match(title)
    return re.findall(PART, match[2]) if match and not match[1] else []


def code_at(commit):
    """How much there is to look after."""
    lines = run("git", "grep", "-c", "", commit, "--", "crates/*.rs", check=False).splitlines()
    return {"lines": sum(int(line.rsplit(":", 1)[1]) for line in lines)}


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
    """The steps, and (when, title, lines) of each change of any kind that was merged.

    A step builds a part of the roadmap. Any other change is asked for its measurements, too, while it is one of the newest.
    """
    fields = "number,title,createdAt,mergedAt,mergeCommit,isCrossRepository,headRefName"
    prs = json.loads(run("gh", "pr", "list", "-R", REPO, "--state", "merged", "--base", "main",
                         "-L", "9999", "--json", fields))
    own = {pr["number"]: pr for pr in sorted(prs, key=lambda p: p["mergedAt"]) if not pr["isCrossRepository"]}
    ours = {n: pr for n, pr in own.items() if built(pr["title"]) or str(n) in saved or n in list(own)[-LATELY:]}
    if lost := set(saved) - {str(n) for n in ours}:
        sys.exit(f"saved steps that GitHub does not name any more: {sorted(lost)}")  # rather an old page than a wrong one
    # A step costs about 50 questions, and GitHub allows 1000 an hour. If the saved numbers are ever lost,
    # each run asks for the newest steps that are missing, until all are there again.
    news, left = {}, AT_ONCE
    for number, pr in reversed(ours.items()):
        age = now - when(pr["mergedAt"])
        if not left or saved.get(str(number), {}).get("asked") or age > KEPT:
            continue
        try:
            news[number] = measured_for(pr["mergeCommit"]["oid"], pr["headRefName"], age)
        except subprocess.CalledProcessError as error:
            print(f"step {number} has to wait: {error.stderr or error}", file=sys.stderr)
        left -= news.get(number, {}) is not None  # one that has to wait for its checks takes no place
    steps = []
    for number, pr in ours.items():
        step, commit = saved.get(str(number), {}), pr["mergeCommit"]["oid"]
        if old := step.pop("budget", None):  # early steps saved three rows of Linux
            rows = {name: [*old[key], unit] for key, name, unit in OLD if key in old}
            step["systems"] = {"Linux": {"rows": rows, "tests": {}, "log": ""}}
        step.setdefault("systems", {})
        new = news.get(number)
        for system, one in (new or {}).items():
            old = step["systems"].get(system, {"rows": {}, "tests": {}, "log": ""})
            step["systems"][system] = {"rows": old["rows"] | one["rows"], "tests": old["tests"] | one["tests"], "log": one["log"] or old["log"]}
        if new is not None or now - when(pr["mergedAt"]) > KEPT:
            step["asked"] = True
        hours = (when(pr["mergedAt"]) - when(pr["createdAt"])).total_seconds() / 3600
        step.update(number=number, id=" ".join(built(pr["title"])), merged=pr["mergedAt"], hours=round(hours, 1), **code_at(commit))
        for old in ("title", "opened", "tests", "main", "libraries"):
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
SYSTEMS = {"dark": ("#338ced", "#e76624", "#00a888"), "light": ("#257de0", "#f47230", "#00b894")}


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
        match = TITLE.match(title) and re.search(r"(\d\d)[a-z]?", title)  # the first part that the title names
        row = "" if not match else match[0] if match[0] in own else match[1] if match[1] in numbers else ""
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


def trend(points, today):
    """The change since the value of 10 steps ago, but at least since an earlier day, said with that day."""
    if len(points) < 2:
        return ""
    earlier = [p for p in points[:-1] if p[0].date() < today]
    since, before = min(points[-min(11, len(points))], earlier[-1]) if earlier else points[0]
    now, day = points[-1][1], f"since {since:%-d %b}" if since.date() < today else "today"
    if now == before or before and not round(100 * (now - before) / before):
        return f"steady {day}"
    return f"{100 * (now - before) / before:+.0f} % {day}" if before else f"from 0 {day}"


def line_of(points, start, end, box, most):
    """The way of a stepped line in a box (left, right, base, height), and the height of its end."""
    left, right, base, high = box
    span = max((end - start).total_seconds(), 1)
    at = [(left + max((t - start).total_seconds(), 0) / span * (right - left), base - v / most * high) for t, v in points]
    way = f"M{at[0][0]:.1f} {at[0][1]:.1f}" + "".join(f"H{x:.1f}V{y:.1f}" for x, y in at[1:]) + f"H{right:.1f}"
    return way, at[0][0], at[-1][1]


def board(cells, today, mode):
    """Numbers beside each other: what it is, the number, a line below it, the change, and how it got there (each in its own scale)."""
    ink, soft, back, line = COLORS[mode]
    out = [f'<rect width="900" height="156" rx="14" fill="{back}"/>', f'<path d="M18 52H882" stroke="{soft}" stroke-opacity=".3"/>',
           words(18, 89, "Weave", ink, 16, 'font-weight="700"')]
    for x, (head, value, below, points) in zip((170, 414, 658), cells):
        some = points[-20:]
        low, most = min(v for _, v in some), max(v for _, v in some)
        low -= max(.08 * most - (most - low), 0) / 2  # a small wobble stays small
        span = max(most - low, .08 * most) or 1
        at = [(x + 210 - 4 * (len(some) - 1 - k), 102 - (v - low) / span * 28) for k, (_, v) in enumerate(some)]
        way = f"M{at[0][0]} {at[0][1]:.1f}" + "".join(f"H{a}V{b:.1f}" for a, b in at[1:])
        out += [words(x, 32, head, soft, 13), words(x, 89, value, ink, 21, 'font-weight="700"'), words(x, 110, below, soft, 12.5),
                words(x, 127, trend(points, today), soft, 12.5), f'<path d="{way}" fill="none" stroke="{line}" stroke-width="2"/>'
                f'<circle cx="{at[-1][0]}" cy="{at[-1][1]:.1f}" r="3.5" fill="{line}"/>']
    return drawing(900, 156, "Growth", out)


def together(title, tiles, times, today, mode):
    """One chart for each question, one line for each system, over the last 40 changes. Below each other in pairs, or one over the whole width."""
    ink, soft, back, _ = COLORS[mode]
    wide, high = (440 if len(tiles) > 1 else 900), 250
    times = times[-40:]
    at = {t: n for n, t in enumerate(times)}
    out = []
    for k, (head, below, unit, series) in enumerate(tiles):
        left, top = k % 2 * 460, k // 2 * 270
        x0, x1, y0, y1 = left + 18, left + wide - 146, top + 74, top + high - 34
        # A line starts with what was measured last before the first of these changes.
        seen = {system: [p for p in points if p[0] <= times[0]][-1:] + [p for p in points if p[0] > times[0]] for system, points in series.items()}
        most = (max((v for points in seen.values() for _, v in points), default=0) or 1) * 1.06
        out += [f'<rect x="{left}" y="{top}" width="{wide}" height="{high}" rx="14" fill="{back}"/>',
                words(x0, top + 30, head, ink, 16, 'font-weight="700"'), words(x0, top + 50, below, soft, 13),
                f'<path d="M{x0} {y0}H{x1}M{x0} {(y0 + y1) / 2}H{x1}" stroke="{soft}" stroke-opacity=".25"/>',
                f'<path d="M{x0} {y1}H{x1}" stroke="{soft}" stroke-opacity=".6"/>',
                words(x0, y1 + 22, f"{times[0]:%-d %B}", soft, 12), words(x1, y1 + 22, "today", soft, 12, 'text-anchor="end"')]
        ends = []
        for color, (system, points) in zip(SYSTEMS[mode], series.items()):
            if not points:
                ends.append((y1, system, "", "not measured now"))
                continue
            way = [(x0 + at.get(t, 0) / max(len(times) - 1, 1) * (x1 - x0), y1 - v / most * (y1 - y0)) for t, v in seen[system]]
            line = f"M{way[0][0]:.1f} {way[0][1]:.1f}" + "".join(f"H{a:.1f}V{b:.1f}" for a, b in way[1:]) + f"H{x1}"
            out.append(f'<path d="{line}" fill="none" stroke="{color}" stroke-width="2.2"/>'
                       f'<circle cx="{x1}" cy="{way[-1][1]:.1f}" r="4" fill="{color}" stroke="{back}" stroke-width="2"/>')
            ends.append((way[-1][1], system, shown(points[-1][1], unit), trend(points, today)))
        ends.sort(key=lambda e: e[0])
        # Each label stands at the end of its line, but never on another one.
        place = [y for y, *_ in ends]
        for n in range(1, len(place)):
            place[n] = max(place[n], place[n - 1] + 36)
        for n in reversed(range(len(place))):
            place[n] = min(place[n], y1 - 4 - 36 * (len(place) - 1 - n))
        for y, (end, system, value, change) in zip(place, ends):
            out += [f'<path d="M{x1 + 5} {end:.1f}L{x1 + 14} {y:.1f}" stroke="{soft}" stroke-opacity=".4"/>'] if value else []
            out += [f'<text x="{x1 + 18}" y="{y + 1:.1f}" font-size="12.5" fill="{soft}"><tspan font-size="15" font-weight="700" fill="{ink}">{value}</tspan>'
                    f'{" " if value else ""}{system}</text>', words(x1 + 18, round(y + 16, 1), change, soft, 12)]
    rows = (len(tiles) + 1) // 2
    return drawing(900, high * rows + 20 * (rows - 1), title, out)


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
            name = first_up(where)
            if what in cells.get(name, {}):
                name = where  # two names with the same short form
            cells.setdefault(name, {})[what] = row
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
           words(50, 27, "is the limit of today. Percent: what changed lately.", soft, 12)]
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
                change = re.sub(" (since|today).*|steady.*", "", trend(points, end.date()))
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
    steps = [s for s in steps if s["id"] or s["systems"]]  # a change of words measured nothing
    site, start = f"https://github.com/{REPO}", when(steps[0]["merged"])
    done = sum(state == "done" for _, _, state, *_ in entries)
    here = " and ".join(f"{title}, {ready} of {parts} parts" for _, title, state, ready, parts in entries if state == "started")

    def recent(system, field):  # what has not been measured for 10 steps is no number of today
        return {name: value for s in steps[-LATELY:] for name, value in s["systems"].get(system, {}).get(field, {}).items()}

    base, app, rest = "Size, background part", "Size, app", "Memory, at rest"

    def total(system, *names, field="rows"):
        return history(steps, system, names, field) if set(names) <= set(recent(system, field)) else []

    def three(*names, field="rows"):
        return {system: total(system, *names, field=field) for system in JOBS}

    weight = [("Size, everything", "app, background part and command", "bytes", three(base, app, "Size, command")),
              ("Size, background", "the part that always runs", "bytes", three(base)),
              ("Memory, app open", "while you look at it", "KiB", three(rest, "Memory, app")),
              ("Memory, app closed", "what stays all day", "KiB", three(rest))]
    tests = [("Tests that ran and passed", "a change goes in only if all of them pass", "", three("service", "app", field="tests"))]
    times = [when(s["merged"]) for s in steps]
    parts = [s for s in steps if s["id"]]
    hours = [(when(s["merged"]), median(p["hours"] for p in parts[max(0, n - 9):n + 1])) for n, s in enumerate(parts)]
    grows = [("Lines of code", f"{steps[-1]['lines']:,}", "with tests", [(t, s["lines"]) for t, s in zip(times, steps)]),
             ("Changes", str(len(merged)), "since the start", [(t, n + 1) for n, (t, *_) in enumerate(merged)]),
             ("Time to merge", f"{hours[-1][1]:.1f} h", "usual time lately", hours)]
    drawn = {}
    for mode in COLORS:
        drawn |= {f"road-{mode}": road(entries, merged, now, mode), f"weight-{mode}": together("Size and memory", weight, times, now.date(), mode),
                  f"tests-{mode}": together("Tests", tests, times, now.date(), mode),
                  f"grows-{mode}": board(grows, now.date(), mode)}

    def told(tiles):
        return "; ".join(f"{head}: " + (", ".join(f"{system} {shown(points[-1][1], unit)}" for system, points in series.items() if points) or "not measured now")
                         for head, _, unit, series in tiles)

    def picture(name, said):
        return ('<picture><source media="(prefers-color-scheme: dark)" '
                f'srcset="images/progress-{name}-dark.svg"><img alt="{html.escape(said)}" '
                f'src="images/progress-{name}-light.svg" width="100%"></picture>')

    every, logs = [], []
    for system in JOBS:
        names = recent(system, "rows")
        log = next((s["systems"][system]["log"] for s in reversed(steps[-LATELY:]) if s["systems"].get(system, {}).get("log")), "")
        if not names:
            continue
        rows = [(name, history(steps, system, [name]), limit, unit) for name, (_, limit, unit) in sorted(names.items())]
        drawn |= {f"every-{system.lower()}-{mode}": table(rows, start, now, mode) for mode in COLORS}
        said = "; ".join(f"{name}: {shown(points[-1][1], unit)} of {shown(limit, unit)}" for name, points, limit, unit in rows)
        every += [f"**{system}, {len(rows)} measurements**", "", picture(f"every-{system.lower()}", said), ""]
        logs += [f"[{system}]({log.split('/job/')[0]})"] if log else []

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
        "## Are we still light?", "", picture("weight", told(weight)), "",
        "## Does it still work?", "", picture("tests", told(tests)), "",
        "## Growing too fast?", "", picture("grows", ", ".join(f"{head}: {value}" for head, value, *_ in grows)), "",
        *fold("<b>Every measurement</b>", *every),
        *fold("<b>Can I trust these numbers?</b>",
              f"- **Nobody types them in.** A script reads them from the logs of our checks and from GitHub. See for yourself: {', '.join(logs) or 'no logs yet'} (needs a GitHub account).",
              "- **On your computer they can differ.** We measure on fresh computers at GitHub. The Mac there has an Intel chip.",
              "- **On a Mac the installed app takes about twice as much.** It holds two versions, for Intel and for Apple chips. We measure one.",
              "- **Do not compare the memory of two systems.** Each counts it in its own way. With the app open, two measurements are added, and what both parts share counts twice.",
              "- **Small print of the measurements.** 0 ms means less than one step of the clock, on Linux 10 ms. \"Own memory\" leaves out the program file and what is shared with others. On Windows, all that is measured with a device that is away is measured without the icon. In the charts each change takes the same width; under \"Every measurement\" it is real time.",
              "- **Tests cannot replace people.** Real mice, screens and networks are tried by hand.",
              *([f"- **Downloads of {clean(out['tag_name']).removeprefix('v')}:** {count}, our own trials included."] if out else [])), "",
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
    for title, parts in {"19f3: Files": "19f3", "02b: x": "02b", "22a and 22b: x": "22a 22b", "19h1, 19h2: x (y)": "19h1 19h2", "21d step 1: x": "21d",
                         "21d steps 2 and 3: x": "21d", "04e, part 3: From 51.2 on": "04e", "Plan 19: x": "", "04-ci: x": "", "22 files: x": "", "3 of 4: x": ""}.items():
        assert built(title) == parts.split(), (title, built(title))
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
    day = when("2026-01-01T00:00:00Z")
    days = lambda *values: [(day + timedelta(days=n), v) for n, v in enumerate(values)]
    here = (day + timedelta(days=11)).date()
    assert trend(days(100, 103), here) == "+3 % since 1 Jan" and trend(days(1, 100, *[110] * 10), here) == "+10 % since 2 Jan" and trend(days(5), here) == ""
    assert [trend(days(*v), (day + timedelta(days=1)).date()) for v in ((5, 5), (4, 2), (0, 9), (0, 0))] == [
        "steady since 1 Jan", "-50 % since 1 Jan", "from 0 since 1 Jan", "steady since 1 Jan"]
    # Many steps in one day: against the evening before, or "today" if there is none.
    busy = [(day, 50), (day + timedelta(hours=9), 100), *((day + timedelta(days=1, hours=n), 100 + n) for n in range(13))]
    assert trend(busy, (day + timedelta(days=1)).date()) == "+12 % since 1 Jan" and trend(busy[2:], (day + timedelta(days=1)).date()) == "+12 % today"

    # Three systems in one chart: the scale starts at 0, labels keep apart, and a system that nobody measures says so.
    drawn = together("t", [("Size", "below", "", {"Linux": days(50, 100), "Mac": days(100, 99), "Windows": []})], [t for t, _ in days(0, 0)], here, "dark")
    assert 'd="M18.0 149.0H754.0V82.0H754"' in drawn and ">100</tspan> Linux" in drawn and ">99</tspan> Mac" in drawn and ">not measured now</text>" in drawn, drawn
    assert re.findall(r'<text x="772" y="([\d.]+)" font-size="12.5"', drawn) == ["83.0", "119.0", "213.0"]
    assert all(color in drawn for color in SYSTEMS["dark"][:2]) and SYSTEMS["dark"][2] not in drawn
    # The value before the 40 changes gives the start of the line and stays in the picture, older ones do not count.
    drawn = together("t", [("Size", "below", "bytes", {"Linux": [p for p in days(900, 10, *[5] * 40) if p[0] != day + timedelta(days=2)]})], [t for t, _ in days(*[0] * 42)], here, "dark")
    assert re.search(r'd="M18\.0 82\.0H36\.9V149\.0', drawn), re.findall(r'd="M18.0 [^"]{0,40}', drawn)
    four = together("t", [(str(n), "", "bytes", {"Linux": days(1)}) for n in range(4)], [day], here, "light")
    assert 'viewBox="0 0 900 520"' in four and all(f'<rect x="{x}" y="{y}"' in four for x in (0, 460) for y in (0, 270))

    drawn = board([("Size", "5 MB", "below", days(1, 1, 3))], here, "dark")
    assert ">5 MB</text>" in drawn
    assert re.search(r'd="M\d+ 102.0H\d+V102.0H380V74.0"', drawn), drawn
    # A wobble of 1 % is not drawn as high as the tile.
    drawn = board([("Size", "5 MB", "below", days(100, 101))], here, "dark")
    high = [float(v) for v in re.search(r'd="M\d+ ([\d.]+)H\d+V([\d.]+)"', drawn).groups()]
    assert 3 < high[0] - high[1] < 4

    # Each measurement has one place in the grid, and a new kind gets one, too.
    names = ["Size, app", "Memory, app", "Own memory, app", "App: a", "App: b", "Memory, at rest", "Own memory, at rest", "Memory, icon off",
             "Time, at rest", "Wakeups, at rest", "Memory, files for a device that is away", "New", "Memory, this one may control a connected one", "Memory, this one may control a connected two"]
    places = [(title, [(name, [(label, row and row[0]) for label, row in cells]) for name, cells in lines]) for title, lines in blocks([(n,) for n in names])]
    assert sorted(row for _, lines in places for _, cells in lines for _, row in cells if row) == sorted(names)
    assert [title for title, _ in places] == ["Size", "Background part", "Background part", "App", "Other"]
    assert places[1][1] == [("At rest", [(what, f"{what}, at rest") for what in ("Memory", "Own memory", "Time")]),
                            ("Files on, device away", [("Memory", "Memory, files for a device that is away"), ("Own memory", None), ("Time", None)]),
                            ("Icon off", [("Memory", "Memory, icon off"), ("Own memory", None), ("Time", None)]),
                            ("May control a neighbour", [("Memory", names[-2]), ("Own memory", None), ("Time", None)]),
                            ("this one may control a connected two", [("Memory", names[-1]), ("Own memory", None), ("Time", None)])]
    assert [blocks([(f"Memory, {n}",)])[0][1][0][0] for n in ("clipboard for a device that is away", "notifications of a device that is away",
            "a connected computer may control this one", "this one may control a connected neighbour, pointer at home")] == [
        "Clipboard on, device away", "Notifications on, device away", "May be controlled", "May control a neighbour"]
    assert places[2][1][0] == ("At rest", [("Wakeups", "Wakeups, at rest")]) and places[3][1][0][1][1] == ("Own memory", "Own memory, app")
    over = table([("Memory, app", [(day, 5), (day + timedelta(days=1), 30)], 10, "KiB")], day, day + timedelta(days=1), "dark")
    half = table([("Memory, app", [(day, 5)], 10, "KiB")], day, day + timedelta(days=1), "dark")
    assert 'cy="93.0"' in half  # 5 of 10 is half as high as the limit
    assert "of 10 KB, +500 %<" in over and ">31 KB</text>" in over and 'M240 97.3h84' in over and 'cy="80.0"' in over and '<path d="M240 ' in over
    # A job that is called differently now would be missing without a word.
    jobs = re.findall(r"^  ([\w-]+):$", (Path(__file__).resolve().parents[1] / ".github/workflows/ci.yml").read_text(), flags=re.M)
    for name in (name.split(" ")[0] for names in JOBS.values() for name in names):
        assert any(re.fullmatch(name, job) for job in jobs), f"no job {name} in ci.yml"

    # The names of jobs in finished runs, the old ones, too. Each pattern finds one of them.
    real = {"Linux": ["linux", "linux-tests", "window (ubuntu-24.04)", "app (ubuntu-24.04)"], "Mac": ["macos-intel", "macos-tests", "window (macos-26-intel)", "app (macos-26-intel)", "mac-image"],
            "Windows": ["windows", "windows-tests", "windows-window", "windows-app"]}
    assert {system: [kind for name in names for pattern, kind in JOBS[system].items() if re.fullmatch(pattern, name)] for system, names in real.items()} == {
        "Linux": ["", "service", "app", "app"], "Mac": ["", "service", "app", "app", ""], "Windows": ["", "service", "app", "app"]}

    # From GitHub's answers to the saved steps, with a made-up GitHub.
    def pull(n, title, fork=False):
        return dict(number=n, title=title, createdAt=f"2026-01-{n:02}T00:00:00Z", mergedAt=f"2026-01-{n:02}T06:00:00Z", headRefName="b",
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
            return {"log": "\0c1\n\n1\t1\ta.rs\n\0c4\n\n5\t0\tb\n", "grep": "c1:a.rs:7\nc1:b.rs:3\n"}[cmd[1]]
        return json.dumps(next(answer for part, answer in answers if part in " ".join(cmd)))

    global run
    real, run = run, fake
    try:
        saved = {"3": {"budget": {"rss": [1, 2]}, "title": "x", "main": "failed", "libraries": 9}}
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
        answers[0] = ("pr list", [pull(n, "Repair") for n in range(1, 13)])
        newest, _ = merged_steps({"1": {"asked": True}}, when("2026-01-13T09:00:00Z"))
        logs.pop("10")
        broken, _ = merged_steps({}, when("2026-01-07T09:00:00Z"))
    finally:
        run = real
    assert [[s["number"] for s in some if s.get("asked")] for some in (few, later, early, broken)] == [
        [5, 6, 7], [2, 3, 4, 5, 6, 7], [2, 3, 4, 6, 7], []]
    # A change that builds no part is there while it is new, or if its measurements were saved.
    assert [s["number"] for s in newest] == [1, *range(3, 13)] and newest[-1]["systems"]["Linux"]["rows"]
    one = joined[0]["systems"]
    assert one["Mac"] == half and one["Linux"]["tests"] == {"service": 9, "app": 2} and len(one["Linux"]["rows"]) == 5
    assert [s["id"] for s in steps] == ["01", "03", "", "05"] and [m[2] for m in merged] == [2, 0, 0, 5, 0]
    first, third, _, last = steps
    assert (first["hours"], first["lines"], first["asked"]) == (6, 10, True)
    assert first["systems"]["Linux"]["rows"] == measurements(log) and first["systems"]["Linux"]["tests"] == {"app": 2}
    assert first["systems"]["Windows"]["rows"] == measurements(windows) and first["systems"]["Windows"]["tests"] == {"service": 2}
    assert "Mac" not in first["systems"] and "/runs/1/job/10" in first["systems"]["Linux"]["log"]
    assert not {"title", "main", "budget", "libraries"} & set(third) and "asked" not in last  # its checks still run
    assert again[0]["systems"] == {}  # what is there is not asked for again
    assert [s["systems"] for s in forgotten] == [{}, {"Linux": {"rows": {"Memory, at rest": [1, 2, "KiB"]}, "tests": {}, "log": ""}}, {}, {}]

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
    assert "Weave 0.1.0**, since 1 January 2026" in text and "Downloads of 0.1.0:** 3," in text
    assert "1 of 3 milestones are built.** Now: Mouse (KVM), 1 of 2 parts" in text and "not measured now" in charts["weight-dark"]
    assert "**Linux, 4 measurements**" in text and "**Mac, " not in text
    assert "Out now" not in page(steps, merged, entries, others, now)[0]
    assert all(f'images/progress-{name}.svg"' in text for name in charts) and charts["weight-light"] != charts["weight-dark"]
    assert all(svg.startswith("<svg") and svg.endswith("</svg>\n") for svg in charts.values())

    # Known values in, the right sums out. A row that nobody measures any more leaves the page.
    def step(n, rows, **more):
        one = {"rows": {name: [value * 10**6, 10**9, "bytes"] for name, value in rows.items()}, "tests": {"service": 5, "app": 2}, "log": f"L{n}"}
        return dict(dict(number=n, id="01", merged=f"2026-01-{n:02}T00:00:00Z", hours=n, lines=n, systems={"Linux": one}), **more)

    parts = {"Size, background part": 5, "Size, app": 10, "Size, command": 1, "Memory, at rest": 7, "Memory, app": 14, "<b>": 1}
    text, _ = page([step(n, parts) for n in range(1, 13)], merged, entries, [], now)
    assert 'alt="Size, everything: Linux 16.0 MB; Size, background: Linux 5.0 MB; Memory, app open: Linux 21504.0 MB; Memory, app closed: Linux 7168.0 MB"' in text
    assert 'alt="Tests that ran and passed: Linux 7"' in text
    assert "[Linux](L12)" in text and "<b>:" not in text and "&lt;b&gt;: 1.0 MB" in text
    assert "Lines of code: 12, Changes: 5, Time to merge: 7.5 h" in text
    gone = [step(1, parts), *(step(n, {"Size, background part": 5}) for n in range(2, 13)), step(13, {}, systems={})]
    text, _ = page(gone, merged, entries, [], now)
    assert "Size, everything: not measured now; Size, background: Linux 5.0 MB" in text and "**Linux, 1 measurements**" in text
    assert "no logs yet" in page([step(1, {}, systems={})], merged, entries, [], now)[0]

    # Two systems with values that grow. The last change is of the day before.
    def both(n):
        def one(*sizes):
            names = ["Size, background part", "Size, app", "Size, command", "Memory, at rest", "Memory, app"]
            return {name: [value, 500 * 10**6 - n * 10**6, "KiB" if "Memory" in name else "bytes"] for name, value in zip(names, sizes)}
        mega = 10**6
        return dict(number=n, id="01", merged=f"2026-01-{n:02}T00:00:00Z", hours=n * n, lines=100 * n, systems={
            "Linux": {"rows": one((10 + n) * mega, 20 * mega, mega, 1000 * n, 5000), "tests": {"service": 100 + n, "app": 2}, "log": "https://x/runs/1/job/2"},
            "Mac": {"rows": one((100 + n) * mega, 50 * mega, 2 * mega, 3000 * n, 7000), "tests": {"service": 50 + n, "app": 3}, "log": "https://x/runs/3/job/4"}})
    text, charts = page([both(n) for n in range(1, 13)], [(day + timedelta(days=n), "x", 1) for n in (0, 0, 2, 11)], entries, [{**out, "tag_name": "v1<b>"}],
                        when("2026-01-13T09:00:00Z"))
    assert ('alt="Size, everything: Linux 43.0 MB, Mac 164.0 MB; Size, background: Linux 22.0 MB, Mac 112.0 MB; '
            'Memory, app open: Linux 17.4 MB, Mac 44.0 MB; Memory, app closed: Linux 12.3 MB, Mac 36.9 MB"') in text, text
    assert 'alt="Tests that ran and passed: Linux 114, Mac 65"' in text and "Lines of code: 1,200, Changes: 4, Time to merge: 56.5 h" in text
    assert "[Linux](https://x/runs/1), [Mac](https://x/runs/3) (needs" in text and "1<b>" not in text and "Size, background part: 22.0 MB of 488.0 MB" in text
    # A change that builds no part counts for what it measured, and one that measured nothing leaves all as it is.
    smaller = dict(both(13), id="", hours=999, systems={"Linux": {"rows": {"Size, app": [19 * 10**6, 99 * 10**6, "bytes"]}, "tests": {}, "log": ""}})
    repaired, _ = page([*(both(n) for n in range(1, 13)), smaller, dict(both(14), id="", lines=1, systems={})], merged, entries, [], now)
    assert "Size, everything: Linux 42.0 MB, Mac 164.0 MB; Size, background: Linux 22.0 MB" in repaired, repaired
    assert "Lines of code: 1,300" in repaired and "Time to merge: 56.5 h" in repaired
    said = {name: re.sub(r"<title>.*?</title>|<[^>]*>", "|", svg) for name, svg in charts.items()}
    said = {name: [word.strip() for word in svg.split("|") if word.strip()] for name, svg in said.items()}
    assert said["weight-dark"][:11] == ["Size, everything", "app, background part and command", "1 January", "today", "164.0 MB", "Mac", "+6 % since 2 Jan",
                                        "43.0 MB", "Linux", "+30 % since 2 Jan", "Windows"], said["weight-dark"]
    assert said["tests-light"][4:10] == ["114", "Linux", "+10 % since 2 Jan", "65", "Mac", "+18 % since 2 Jan"], said["tests-light"]
    assert said["grows-dark"] == ["Weave", "Lines of code", "1,200", "with tests", "+500 % since 2 Jan", "Changes", "4", "since the start", "+300 % since 1 Jan",
                                  "Time to merge", "56.5 h", "usual time lately", "+2160 % since 2 Jan"], said["grows-dark"]
    assert "of 488.0 MB, +83 %" in said["every-linux-dark"], said["every-linux-dark"]
    # Lines of code grow evenly, so each part of their way is as high as the one before.
    way = [float(y) for y in re.findall(r"V([\d.]+)", re.search(r'd="(M336[^"]*)"', charts["grows-dark"])[1])]
    assert len(way) == 11 and max(a - b for a, b in zip(way, way[1:])) - min(a - b for a, b in zip(way, way[1:])) < .3, way
    assert re.search(r'd="M240.0 [\d.]+H246.8V', charts["every-mac-dark"])  # the grid: one day of 12.4
    # Two changes, both of yesterday: the numbers say so, and not "today".
    two = [dict(both(n), merged=f"2026-01-12T{n}:00:00Z") for n in (11, 12)]
    _, charts = page(two, [(when(s["merged"]), "x", 1) for s in two], entries, [], when("2026-01-13T09:00:00Z"))
    assert [charts[f"{name}-dark"].count("since 12 Jan<") for name in ("weight", "tests", "grows")] == [8, 2, 3]

    later = [("18a", "First, x", "done", 1, 1), ("18b", "A <b> title that is far too long for its row", "open", 0, 1)]
    work = [(when("2025-12-01T00:00:00Z"), "18a: long ago", 9999), (now, "18a1: x", 100), (now, "Plan 18b: y", 25), (now, "77: z", 0)]
    assert road(later, [*work[:2], (now, "18b and 18c: y", 25), work[3]], now, "dark") == road(later, work, now, "dark")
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
    done = {part for s in steps if s["number"] != 261 for part in s["id"].split()}  # 261 says "11h", but is a part of S8 in plan 11
    entries = roadmap(Path("docs/plan/00-roadmap.md").read_text(), done)
    releases = json.loads(run("gh", "api", f"repos/{REPO}/releases"))
    text, charts = page(steps, merged, entries, releases, now)
    (wiki / "Progress.md").write_text(text)
    for old in (wiki / "images").glob("progress-*.svg"):
        old.unlink()
    for name, svg in charts.items():
        (wiki / "images" / f"progress-{name}.svg").write_text(svg)
    data.write_text(json.dumps({s["number"]: s for s in steps}, indent=1) + "\n")


if __name__ == "__main__":
    main()
