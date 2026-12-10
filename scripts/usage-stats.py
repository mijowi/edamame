#!/usr/bin/env python3
"""Update the `stats` branch: the daily estimate of active installs.

    gh api --paginate --slurp 'repos/OWNER/REPO/releases?per_page=100' |
        scripts/usage-stats.py STATS_DIR

Reads GitHub's release list on stdin, appends the current download count of each release's
update.json to STATS_DIR/downloads.csv, and regenerates STATS_DIR's dau.svg and README.md from
the whole file.  Run daily by .github/workflows/usage-stats.yml; see docs/dev/usage-stats.md.
Standard library only.
"""

import csv
import json
import sys
from collections import defaultdict
from datetime import datetime, timedelta, timezone
from pathlib import Path

ASSET = "update.json"
WINDOW = 7  # days in the moving average
TABLE_DAYS = 30


# ── Data ──────────────────────────────────────────────────────────────────


def read_counts(pages):
    """{tag: download count} for the published releases that carry the asset."""
    return {
        release["tag_name"]: asset["download_count"]
        for page in pages
        for release in page
        if not release["draft"]
        for asset in release["assets"]
        if asset["name"] == ASSET
    }


def append_counts(path, now, counts):
    is_new = not path.exists()
    with path.open("a", newline="") as f:
        out = csv.writer(f, lineterminator="\n")
        if is_new:
            out.writerow(["timestamp", "tag", "downloads"])
        for tag, count in sorted(counts.items()):
            out.writerow([now.strftime("%Y-%m-%dT%H:%M:%SZ"), tag, count])


def read_snapshots(path):
    """[(time, {tag: count})], oldest first."""
    snapshots = defaultdict(dict)
    with path.open(newline="") as f:
        for row in csv.DictReader(f):
            when = datetime.fromisoformat(row["timestamp"].replace("Z", "+00:00"))
            snapshots[when][row["tag"]] = int(row["downloads"])
    return sorted(snapshots.items())


def midnight(day):
    return datetime(day.year, day.month, day.day, tzinfo=timezone.utc)


def daily_counts(snapshots):
    """[(day, downloads)] for each UTC day that the snapshots cover from start to end.

    Runs don't land exactly at midnight, and one may be missed, so the increase between two
    snapshots is spread evenly over the time between them.
    """
    if len(snapshots) < 2:
        return []
    per_day = defaultdict(float)
    start, seen = snapshots[0][0], dict(snapshots[0][1])
    for end, counts in snapshots[1:]:
        increase = 0
        for tag, count in counts.items():
            # A new release starts from 0.  So does a count that fell: its file was replaced.
            before = seen.get(tag, 0)
            increase += count - before if count >= before else count
            seen[tag] = count
        at = start
        while at < end:
            until = min(end, midnight(at.date() + timedelta(days=1)))
            per_day[at.date()] += increase * ((until - at) / (end - start))
            at = until
        start = end

    # The first run opens its day a few minutes late, so days are complete from the next one.
    day, last = snapshots[0][0].date() + timedelta(days=1), snapshots[-1][0].date()
    days = []
    while day < last:
        days.append((day, per_day[day]))
        day += timedelta(days=1)
    return days


def moving_average(days):
    """[(day, mean of the WINDOW days ending there)], starting once there are that many."""
    return [
        (days[i][0], sum(n for _, n in days[i + 1 - WINDOW : i + 1]) / WINDOW)
        for i in range(WINDOW - 1, len(days))
    ]


# ── Output ────────────────────────────────────────────────────────────────


def axis_step(top):
    """The smallest of 1, 2, 5, 10, 20, 50… that reaches `top` in at most five steps."""
    scale = 1
    while True:
        for m in (1, 2, 5):
            if m * scale * 5 >= top:
                return m * scale
        scale *= 10


def svg(days, averages):
    width, height, left, right, top, bottom = 840, 340, 52, 56, 64, 34
    plot_w, plot_h = width - left - right, height - top - bottom
    step = axis_step(max([n for _, n in days] + [1]))
    y_max = step
    while y_max < max(n for _, n in days):
        y_max += step
    slot = plot_w / len(days)
    bar = min(24, slot - 2 if slot > 4 else slot * 0.7)
    index = {day: i for i, (day, _) in enumerate(days)}

    def x(day):
        return left + slot * (index[day] + 0.5)

    def y(n):
        return top + plot_h * (1 - n / y_max)

    out = [
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" '
        f'width="{width}" height="{height}" role="img" '
        f'aria-label="Daily active installs of edamame, with a {WINDOW}-day average">',
        """<style>
  svg { --bg: #fff; --ink: #191919; --muted: #666; --grid: #e6e6e6; --bar: #b6d5f8; --line: #257de0 }
  @media (prefers-color-scheme: dark) {
    svg { --bg: #191919; --ink: #efefef; --muted: #9c9c9c; --grid: #333; --bar: #0e3d7e; --line: #338ced }
  }
  text { font: 12px system-ui, -apple-system, "Segoe UI", sans-serif; fill: var(--muted) }
  .title { font-size: 15px; font-weight: 600; fill: var(--ink) }
  .value { font-weight: 600; fill: var(--ink) }
</style>""",
        f'<rect width="{width}" height="{height}" rx="6" style="fill: var(--bg)"/>',
        '<text class="title" x="16" y="27">Daily active installs</text>',
        '<rect x="16" y="40" width="10" height="10" rx="2" style="fill: var(--bar)"/>',
        '<text x="31" y="49">Daily</text>',
        '<path d="M72 45h16" style="stroke: var(--line); stroke-width: 2"/>',
        f'<text x="93" y="49">{WINDOW}-day average</text>',
    ]
    for n in range(0, y_max + 1, step):
        out.append(
            f'<path d="M{left} {y(n):.1f}H{width - right}" style="stroke: var(--grid)"/>'
            f'<text x="{left - 8}" y="{y(n) + 4:.1f}" text-anchor="end">{n:,}</text>'
        )
    for day, n in days:
        if n > 0:
            r = min(3, bar / 2, plot_h * n / y_max)
            out.append(
                f'<path d="M{x(day) - bar / 2:.1f} {y(0):.1f}V{y(n) + r:.1f}q0 -{r:.1f} {r:.1f} -{r:.1f}'
                f'h{bar - 2 * r:.1f}q{r:.1f} 0 {r:.1f} {r:.1f}V{y(0):.1f}z" style="fill: var(--bar)">'
                f"<title>{day}: {n:,.0f}</title></path>"
            )
    count = min(6, len(days))
    for k in range(count):
        day = days[round(k * (len(days) - 1) / max(count - 1, 1))][0]
        text = f"{day:%b} {day.day}" + (f", {day.year}" if days[0][0].year != days[-1][0].year else "")
        out.append(f'<text x="{x(day):.1f}" y="{height - 12}" text-anchor="middle">{text}</text>')
    if averages:
        points = " ".join(f"{x(day):.1f},{y(n):.1f}" for day, n in averages)
        day, n = averages[-1]
        out += [
            f'<polyline points="{points}" style="fill: none; stroke: var(--line); '
            'stroke-width: 2; stroke-linejoin: round; stroke-linecap: round"/>',
            f'<circle cx="{x(day):.1f}" cy="{y(n):.1f}" r="4" '
            'style="fill: var(--line); stroke: var(--bg); stroke-width: 2"/>',
            f'<text class="value" x="{width - right + 8}" y="{y(n) + 4:.1f}">{n:,.0f}</text>',
        ]
    out.append("</svg>")
    return "\n".join(out) + "\n"


ABOUT = """\
## What this counts

Once on each day it is used, edamame checks for a new version by downloading a small file, `update.json`, from the latest GitHub release. GitHub publishes how many times each release file has been downloaded, and [a daily workflow](https://github.com/mijowi/edamame/blob/main/.github/workflows/usage-stats.yml) records that number in [downloads.csv](downloads.csv). The increase from one day to the next is roughly the number of installs used that day.

There is no ID and no record of who downloaded the file: only the total, which anyone can see. Turning off **Check for updates** in edamame's settings opts out. [More about the update check](https://github.com/mijowi/edamame/blob/main/docs/security.md#the-update-check-sends-nothing-about-you).

It is an estimate. It misses installs that are offline, have the check turned off, or predate it. It counts someone with two computers twice, and includes downloads by bots and by temporary environments such as containers, which count each time they start fresh. Days are UTC.
"""


def readme(days, averages):
    out = ["# edamame usage\n"]
    if days:
        average = dict(averages)
        day, n = days[-1]
        headline = f"{n:,.0f} on {day}"
        if averages:
            headline = f"**{averages[-1][1]:,.0f}** ({WINDOW}-day average) · {headline}"
        out += [
            f"Daily active installs: {headline}\n",
            "![Daily active installs](dau.svg)\n",
            ABOUT,
            f"## Last {TABLE_DAYS} days\n",
            f"| Day | Installs | {WINDOW}-day average |\n|---|--:|--:|",
        ]
        for day, n in reversed(days[-TABLE_DAYS:]):
            mean = f"{average[day]:,.0f}" if day in average else "–"
            out.append(f"| {day} | {n:,.0f} | {mean} |")
    else:
        out += ["No complete days recorded yet.\n", ABOUT.rstrip()]
    return "\n".join(out) + "\n"


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    folder = Path(sys.argv[1])
    data = folder / "downloads.csv"
    append_counts(data, datetime.now(timezone.utc), read_counts(json.load(sys.stdin)))
    days = daily_counts(read_snapshots(data))
    averages = moving_average(days)
    (folder / "README.md").write_text(readme(days, averages))
    if days:
        (folder / "dau.svg").write_text(svg(days, averages))


if __name__ == "__main__":
    main()
