# Usage stats

> Part of the edamame contributor deep-dives. Index and project-wide conventions: [`AGENTS.md`](../../AGENTS.md). Sibling docs live in [`docs/dev/`](.).

edamame has no telemetry. Its one usage figure, a daily estimate of active installs, is GitHub's public download count for a file the [update check](update-check.md) fetches. Results: the [`stats` branch](https://github.com/mijowi/edamame/tree/stats). What users are told: [security.md](../security.md#the-update-check-sends-nothing-about-you).

## How it works

1. `dist` runs [`scripts/update-json.sh`](../../scripts/update-json.sh) (`extra-artifacts` in `dist-workspace.toml`) and attaches its `update.json` — the tag and the changelog section — to each release.
2. The automatic update check downloads `releases/latest/download/update.json`, at most once per UTC day: at startup, or on the day's first input in a session left open. An idle session doesn't count.
3. [`usage-stats.yml`](../../.github/workflows/usage-stats.yml) runs daily from `main`. It appends every release's count to `downloads.csv` on the orphan `stats` branch (created on the first run) and [`scripts/usage-stats.py`](../../scripts/usage-stats.py) regenerates the chart and README there.

## Keep in mind

- **It stays a bare count.** No ID, query string or machine detail in the request. Adding any makes it telemetry, and `docs/security.md` untrue.
- **Only the automatic check may fetch `update.json`.** The once-a-day gate is the only deduplication, so explicit checks, and sessions that can't save its timestamp (`--no-config`, an unwritable data directory), use the API. Don't download the file in CI or scripts: `release.sh verify` asks the API whether it exists.
- **Don't rename `update.json`.** Shipped versions fetch it by name. A release without it is neither counted nor noticed by the automatic check; add it with `gh release upload`.
- **Don't change its shape** beyond adding fields, for the same reason: `tag_name` and `body`, as in GitHub's release object, so one parser reads both.
- **`downloads.csv` holds raw totals**, not daily differences, so the estimate can be recomputed. A missed run costs resolution, not data: the increase is spread over the gap.
- **GitHub disables scheduled workflows after 60 days without repository activity.** Re-enable it in the Actions tab.
