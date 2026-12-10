#!/usr/bin/env python3
"""Tests for usage-stats.py.  Run by CI; standard library only."""

import importlib.util
import sys
import tempfile
import unittest
import xml.dom.minidom
from datetime import date, datetime, timedelta, timezone
from pathlib import Path

sys.dont_write_bytecode = True
# Loaded by path because the file name's hyphen rules out `import`.
spec = importlib.util.spec_from_file_location("usage_stats", Path(__file__).with_name("usage-stats.py"))
stats = importlib.util.module_from_spec(spec)
spec.loader.exec_module(stats)


def at(day, hour=0, minute=0):
    return datetime(2026, 12, day, hour, minute, tzinfo=timezone.utc)


def rounded(snapshots):
    return {day.day: round(n, 6) for day, n in stats.daily_counts(snapshots)}


class DailyCounts(unittest.TestCase):
    def test_needs_a_day_covered_from_start_to_end(self):
        self.assertEqual(rounded([]), {})
        self.assertEqual(rounded([(at(1), {"a": 5})]), {})
        # Dec 1 may have been joined partway, and Dec 2 isn't over.
        self.assertEqual(rounded([(at(1), {"a": 5}), (at(2), {"a": 9})]), {})

    def test_a_day_is_the_increase_across_it(self):
        self.assertEqual(rounded([(at(1), {"a": 5}), (at(2), {"a": 9}), (at(3), {"a": 30})]), {2: 21})

    def test_a_missed_run_spreads_the_increase_over_the_gap(self):
        self.assertEqual(rounded([(at(1), {"a": 0}), (at(2), {"a": 0}), (at(4), {"a": 10})]), {2: 5, 3: 5})

    def test_a_late_run_is_split_at_midnight(self):
        # 24 over the 24 hours from 12:00 on the 2nd: half belongs to each day.
        days = rounded([(at(1), {"a": 0}), (at(2, 12), {"a": 0}), (at(3, 12), {"a": 24}), (at(4), {"a": 24})])
        self.assertEqual(days, {2: 12, 3: 12})

    def test_a_new_release_counts_from_zero(self):
        self.assertEqual(rounded([(at(1), {"a": 5}), (at(2), {"a": 5}), (at(3), {"a": 6, "b": 3})]), {2: 4})

    def test_a_count_that_fell_restarts_from_zero(self):
        self.assertEqual(rounded([(at(1), {"a": 50}), (at(2), {"a": 50}), (at(3), {"a": 2})]), {2: 2})

    def test_a_release_missing_from_one_run_keeps_its_count(self):
        days = rounded([(at(1), {"a": 50, "b": 0}), (at(2), {"b": 0}), (at(3), {"a": 51, "b": 0})])
        self.assertEqual(days, {2: 1})


class MovingAverage(unittest.TestCase):
    def test_starts_with_the_first_full_window(self):
        days = [(date(2026, 12, 1) + timedelta(i), i) for i in range(stats.WINDOW + 1)]
        self.assertEqual(stats.moving_average(days[: stats.WINDOW - 1]), [])
        averages = stats.moving_average(days)
        self.assertEqual([day for day, _ in averages], [days[-2][0], days[-1][0]])
        self.assertEqual(averages[0][1], (stats.WINDOW - 1) / 2)


class Files(unittest.TestCase):
    def test_counts_only_published_releases_with_the_file(self):
        def release(tag, name="update.json", draft=False):
            return {"tag_name": tag, "draft": draft, "assets": [{"name": name, "download_count": 7}]}

        pages = [[release("v3", draft=True), release("v2")], [release("v1", name="other"), release("v0")]]
        self.assertEqual(stats.read_counts(pages), {"v2": 7, "v0": 7})

    def test_snapshots_round_trip(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "downloads.csv"
            stats.append_counts(path, at(1, 0, 7), {"v1": 5})
            stats.append_counts(path, at(2, 0, 7), {"v1": 6, "v2": 1})
            self.assertEqual(
                stats.read_snapshots(path),
                [(at(1, 0, 7), {"v1": 5}), (at(2, 0, 7), {"v1": 6, "v2": 1})],
            )

    def test_the_chart_is_valid_xml_at_any_length(self):
        for length in (1, 2, 7, 40, 900):
            for scale in (0, 1, 1000):
                days = [(date(2026, 1, 1) + timedelta(i), float(i % 13 * scale)) for i in range(length)]
                averages = stats.moving_average(days)
                xml.dom.minidom.parseString(stats.svg(days, averages))
                stats.readme(days, averages)

    def test_the_readme_allows_for_no_data(self):
        self.assertIn("No complete days", stats.readme([], []))


if __name__ == "__main__":
    unittest.main()
