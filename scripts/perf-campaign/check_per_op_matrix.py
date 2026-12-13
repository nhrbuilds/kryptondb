#!/usr/bin/env python3
"""Check the per-op matrix record against its own raw output.

The record (results/2026-12-13/per-op-matrix.md) quotes the row count, how many
rows are at or above 1.00, the rows below with their spread, the lowest single
measurement, the focused re-measurement of the weak rows, and the rows the
approved target table named. This script re-derives every one of those numbers
from the raw files, so the record cannot drift from the measurement -- and it
derives the counts rather than asserting them, so a matrix that changed cannot
be reported as the same matrix.

The same numbers are repeated on the front page and in the campaign, readiness
and roadmap pages, and the sixty-four rows are printed in full by
`per-op_medians.py`. Those are checked the same way: every cell of the README's
comparison table is re-derived from the runs, the raw table's pair for a row is
checked to be the run whose ratio it prints, and each page is checked for the
figures it repeats.

Usage:
  check_per_op_matrix.py [--results-dir scripts/perf-campaign/results/2026-12-13]
"""
from __future__ import annotations

import argparse
import os
import re
import statistics
import sys


class Checker:
    def __init__(self):
        self.passed = 0
        self.failed = []

    def check(self, name, actual, expected):
        if actual == expected:
            self.passed += 1
        else:
            self.failed.append("%s: expected %r, got %r" % (name, expected, actual))


ROW = re.compile(r"^\| (small|medium|huge) \| (.+?) \| (.+?) \| (.+?) \| (.+?) \|$")


def parse_run(path):
    """One run -> {(scale, workload): ratio}."""
    rows = {}
    for line in open(path):
        m = ROW.match(line.strip())
        if not m:
            continue
        scale, name, _kdb, _mongo, ratio = m.groups()
        rows[(scale, name.strip())] = float(re.match(r"([0-9.]+)", ratio.strip()).group(1))
    return rows


def throughput_ratio(kdb, mongo):
    """The ratio a row's two printed values imply (rates divide the other way)."""
    a = float(re.match(r"([0-9.]+)", kdb).group(1))
    b = float(re.match(r"([0-9.]+)", mongo).group(1))
    return a / b if "docs/s" in kdb else b / a


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default=os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                         "results", "2026-12-13"))
    args = ap.parse_args()
    doc_path = os.path.join(args.results_dir, "per-op-matrix.md")
    if not os.path.exists(doc_path):
        print("MISSING %s" % doc_path)
        return 1
    doc = open(doc_path).read()
    c = Checker()

    runs = []
    for i in (1, 2, 3):
        path = os.path.join(args.results_dir, "per-op-run%d.md" % i)
        if not os.path.exists(path):
            print("MISSING %s" % path)
            return 1
        runs.append(parse_run(path))

    keys = sorted(runs[0])
    c.check("the matrix has 64 rows", len(keys), 64)

    medians = {}
    for key in keys:
        vals = [r[key] for r in runs if key in r]
        medians[key] = (statistics.median(vals), min(vals), max(vals))

    below = sorted((m, k) for k, (m, _lo, _hi) in medians.items() if m < 1.0)
    above = len(keys) - len(below)
    c.check("the record quotes the row count", "64 rows" in doc, True)
    c.check("the record quotes the rows at or above 1.00",
            ("%d at or above 1.00" % above) in doc, True)
    c.check("the record quotes the rows below 1.00",
            ("| rows below 1.00× | **%d** |" % len(below)) in doc, True)

    singles = [(k, i, r[k]) for k in keys for i, r in enumerate(runs, 1) if r[k] < 1.0]
    c.check("the record counts the single measurements below 1.00",
            ("| single measurements below 1.00× (of %d) | **%d** |"
             % (3 * len(keys), len(singles))) in doc, True)

    for med, key in below:
        _m, lo, hi = medians[key]
        label = "%s %s" % (key[0], key[1])
        c.check("the record quotes the %s median" % label,
                ("%.2f×" % med) in doc, True)
        c.check("the record quotes the %s minimum" % label,
                ("%.2f×" % lo) in doc, True)
        c.check("the record quotes the %s maximum" % label,
                ("%.2f×" % hi) in doc, True)

    if singles:
        lowest = min(v for _k, _i, v in singles)
        c.check("the record quotes the lowest single measurement",
                ("%.2f×" % lowest) in doc, True)

    # -- the focused re-measurement --
    weak_path = os.path.join(args.results_dir, "per-op-weak-rows-raw.txt")
    c.check("the focused raw file exists", os.path.exists(weak_path), True)
    if os.path.exists(weak_path):
        for line in open(weak_path):
            m = re.match(r"^(small_find_p95|huge_ping|huge_insert|medium_insert"
                         r"|huge_range_sort_limit)\s+kryptondb\s+([0-9.]+) us "
                         r"\| mongod\s+([0-9.]+) us \| ratio ([0-9.]+)x$", line.strip())
            if not m:
                continue
            shape, kdb, mongo, ratio = m.groups()
            c.check("the record quotes the %s kryptondb value" % shape,
                    ("%.1f µs" % float(kdb)) in doc, True)
            c.check("the record quotes the %s mongod value" % shape,
                    ("%.1f µs" % float(mongo)) in doc, True)
            c.check("the record quotes the %s ratio" % shape,
                    ("%.2f×" % float(ratio)) in doc, True)

    # -- the instrument: how many samples each row took ------------------
    stated = {}
    for line in open(os.path.join(args.results_dir, "per-op-run1.md")):
        m = re.match(r"^<!-- samples (\w+) \| (.+?) \| (\d+) -->$", line.strip())
        if m:
            stated[(m.group(1), m.group(2))] = int(m.group(3))
    c.check("the run file records the sample count of every row",
            len(stated) >= 20, True)
    c.check("the harness takes the count from the row's own cost",
            "fn samples_for(one_call_ms: f64) -> usize" in
            open(os.path.join(os.path.dirname(__file__), "..", "..",
                              "crates", "kryptondb-cli", "examples",
                              "bench_parity.rs")).read(), True)
    # Every count the record states must be the count the run used.
    for (scale, row), n in stated.items():
        line = "%s `%s` | **%d**" % (scale, row, n)
        c.check("the record quotes %s %s at %d samples" % (scale, row, n),
                line in doc, True)

    # -- the raw table: each row's pair is the run whose ratio it prints ----
    raw = {}
    for line in open(os.path.join(args.results_dir, "per-op-matrix-raw.md")):
        m = re.match(r"^\| (small|medium|huge) \| (.+?) \| (.+?) \| (.+?) "
                     r"\| ([0-9.]+)x \| ([0-9.]+)x \| ([0-9.]+)x \|$", line.strip())
        if m:
            raw[(m.group(1), m.group(2))] = (m.group(3), m.group(4), float(m.group(5)))
    c.check("the raw table prints the matrix's rows", sorted(raw) == keys, True)

    cells = {}
    for i in (1, 2, 3):
        for line in open(os.path.join(args.results_dir, "per-op-run%d.md" % i)):
            m = ROW.match(line.strip())
            if m:
                cells.setdefault((m.group(1), m.group(2).strip()), []).append(
                    (float(re.match(r"([0-9.]+)", m.group(5).strip()).group(1)),
                     m.group(3).strip(), m.group(4).strip()))
    for key in keys:
        med = medians[key][0]
        _ratio, kdb, mongo = min(cells[key], key=lambda cell: abs(cell[0] - med))
        c.check("the raw table prints the pair of %s %s's median run" % key,
                (raw[key][0], raw[key][1]) == (kdb, mongo), True)
        c.check("the raw table prints %s %s's median" % key,
                abs(raw[key][2] - med) < 0.005, True)

    # -- the front page repeats the huge-scale rows, one by one -------------
    repo = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    readme = open(os.path.join(repo, "README.md")).read()
    readme_rows = [
        ("`find_one` by an indexed field (p50)", "find_one by {i:1} (p50)"),
        ("`find_one` by an indexed field (p95)", "find_one by {i:1} (p95)"),
        ("Range find, sorted, `limit 100`",
         "range {i:>=half} sort i:1 limit 100 (p50)"),
        ("Sorted find on an index, `limit 100`", "sort i:-1 limit 100 (p50)"),
        ("Sorted find on a string field, `limit 100`", "sort s:-1 limit 100 (p50)"),
        ("Full sort of a string field, no limit", "sort s:1 no limit (p50)"),
        ("Projection over a range, `limit 10000`",
         "project {g,s} i:>=half limit 10000 (p50)"),
        ("`count` over an indexed range", "count {i:>=half} (p50)"),
        ("`$match` + `$count` over a scan", "$match+$count over a scan (p50)"),
        ("`distinct` on a field", "distinct g (p50)"),
        ("`$group` into 100 buckets", "$group 100 buckets (p50)"),
        ("`$lookup` + `$count` across two collections",
         "$lookup+$count orders\u2192users (p50)"),
        ("`insert_one` (p50)", "insert_one (p50)"),
        ("Bulk insert", "bulk insert"),
        ("`update_one` by `_id` (p50)", "update_one by _id (p50)"),
        ("`update_many`, 10% of the documents", "update_many 10% of docs (p50)"),
        ("`delete_one` by `_id` (p50)", "delete_one by _id (p50)"),
        ("`delete_many`, 10% of the documents", "delete_many 10% of docs"),
        ("Create an index on `{i: 1}`", "create index {i:1}"),
        ("Create an index on `{g: 1}`", "create index {g:1}"),
        ("`dropDatabase`", "dropDatabase"),
        ("Branch a database (`forkDatabase` vs mongod's `$out` copy)",
         "forkDatabase 500k (O(1) COW)"),
    ]
    c.check("the front page prints every huge-scale row", len(readme_rows), 22)
    for label, workload in readme_rows:
        kdb, mongo, med = raw[("huge", workload)]
        line = "| %s | %s | %s | %.2f\u00d7 |" % (label, kdb, mongo, med)
        c.check("the front page prints %s as the matrix has %s" % (label, workload),
                line in readme, True)

    # -- the pages that repeat the shape of the matrix ---------------------
    median_of_medians = statistics.median(m for m, _lo, _hi in medians.values())
    at_or_above_150 = sum(1 for m, _lo, _hi in medians.values() if m >= 1.5)
    at_or_above_200 = sum(1 for m, _lo, _hi in medians.values() if m >= 2.0)
    huge_drop = medians[("huge", "dropDatabase")]
    medium_drop = medians[("medium", "dropDatabase")]

    campaign = open(os.path.join(repo, "docs", "perf-campaign.md")).read()
    readiness = open(os.path.join(repo, "docs", "readiness.md")).read()
    roadmap = open(os.path.join(repo, "docs", "roadmap.md")).read()
    changelog = open(os.path.join(repo, "CHANGELOG.md")).read()
    counts = "%d rows, all %d at or above 1.00\u00d7" % (len(keys), above)
    median = "%.2f\u00d7" % median_of_medians
    c.check("the front page states the row count and the rows at or above",
            counts in readme, True)
    c.check("the campaign page states the row count and the rows at or above",
            counts in " ".join(campaign.split()), True)
    c.check("the readiness page states the rows at or above",
            "%d at or above 1.00\u00d7" % above in readiness, True)
    c.check("the readiness page states the rows at 1.50 and 2.00",
            ("%d rows are at or above 1.50\u00d7 and %d at or above"
             % (at_or_above_150, at_or_above_200)) in readiness, True)
    c.check("the roadmap page states the row count and the rows at or above",
            counts in " ".join(roadmap.split()), True)
    c.check("the changelog states the rows at or above",
            "all %d of its rows at or above 1.00\u00d7" % len(keys) in changelog, True)
    for name, page in (("front page", readme), ("campaign page", campaign),
                       ("readiness page", readiness), ("roadmap page", roadmap),
                       ("changelog", changelog)):
        c.check("the %s states the median of the row medians" % name,
                median in page, True)
    c.check("the front page states what a drop costs",
            "%s for 500,000 documents against mongod's %s"
            % (raw[("huge", "dropDatabase")][0], raw[("huge", "dropDatabase")][1])
            in readme, True)

    def plain(text):
        return " ".join(text.replace("`", "").split())

    row_medians = sorted(medians.items(), key=lambda item: item[1][0])
    closest = row_medians[:6]
    for (scale, workload), (med, lo, hi) in closest:
        line = ("| %s %s | %.2f\u00d7 | %.2f\u00d7 | %.2f\u00d7 |"
                % (scale, workload, med, lo, hi))
        c.check("the record lists the closest row %s %s" % (scale, workload),
                plain(line) in plain(doc), True)
    c.check("the campaign page states the dropDatabase ratios",
            ("**%.2f\u00d7** at 500,000 documents, **%.2f\u00d7** at 50,000 and "
             "**%.2f\u00d7** at 1,000"
             % (huge_drop[0], medium_drop[0], medians[("small", "dropDatabase")][0]))
            in plain(campaign), True)
    for (scale, workload), (med, lo, hi) in closest[:3]:
        line = ("| %s %s | **%.2f\u00d7** | %.2f\u00d7\u2013%.2f\u00d7 |"
                % (scale, workload, med, lo, hi))
        c.check("the campaign page lists the closest row %s %s" % (scale, workload),
                plain(line) in plain(campaign), True)

    # -- the identity of what was measured -------------------------------
    identity_path = os.path.join(args.results_dir, "server-identity.txt")
    c.check("the run names the binary it measured", os.path.exists(identity_path), True)
    if os.path.exists(identity_path):
        identity = {}
        for line in open(identity_path):
            if "=" in line and not line.startswith("#"):
                key, value = line.strip().split("=", 1)
                identity[key] = value
        c.check("the identity names a sha256 of the binary",
                bool(re.fullmatch(r"[0-9a-f]{64}", identity.get("kryptondb_sha256", ""))),
                True)
        c.check("the identity names the binary's size",
                identity.get("kryptondb_bytes", "").isdigit(), True)
        c.check("the identity names the pid that owned the port",
                identity.get("kryptondb_pid", "").isdigit(), True)
        c.check("the identity names the port the runs measured",
                identity.get("kryptondb_port", "") == "27199", True)

    starts = []
    for i in (1, 2, 3):
        text = open(os.path.join(args.results_dir, "per-op-run%d.md" % i)).read()
        m = re.search(r"load ([0-9.]+)/[0-9.]+/[0-9.]+ at start", text)
        starts.append(m.group(1) if m else "?")
    c.check("the campaign page states the load each run started at",
            "Each run started at %s, %s and %s." % tuple(starts) in campaign, True)
    c.check("the record states the load each run started at",
            "**%s**, **%s**, **%s** (runs 1, 2, 3)" % tuple(starts) in doc, True)

    if c.failed:
        print("FAILED %d of %d checks" % (len(c.failed), c.passed + len(c.failed)))
        for line in c.failed:
            print("  %s" % line)
        return 1
    print("all good: %d checks" % c.passed)
    return 0


if __name__ == "__main__":
    sys.exit(main())
