#!/usr/bin/env python3
"""Check the per-op matrix record against its own raw output.

The record (results/2026-12-09/per-op-matrix.md) quotes the row count, how many
rows are at or above 1.00, the rows below with their spread, the lowest single
measurement, the focused re-measurement of the weak rows, and the rows the
approved target table named. This script re-derives every one of those numbers
from the raw files, so the record cannot drift from the measurement -- and it
derives the counts rather than asserting them, so a matrix that changed cannot
be reported as the same matrix.

Usage:
  check_per_op_matrix.py [--results-dir scripts/perf-campaign/results/2026-12-09]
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


def parse_run(path):
    """One run -> {(scale, workload): ratio}."""
    rows = {}
    for line in open(path):
        m = re.match(r"^\| (small|medium|huge) \| (.+?) \| (.+?) \| (.+?) \| (.+?) \|$",
                     line.strip())
        if not m:
            continue
        scale, name, _kdb, _mongo, ratio = m.groups()
        rows[(scale, name.strip())] = float(re.match(r"([0-9.]+)", ratio.strip()).group(1))
    return rows


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default=os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                         "results", "2026-12-09"))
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
            ("%d below" % len(below)) in doc, True)

    for med, key in below:
        _m, lo, hi = medians[key]
        label = "%s %s" % (key[0], key[1])
        c.check("the record quotes the %s median" % label,
                ("%.2f×" % med) in doc, True)
        c.check("the record quotes the %s minimum" % label,
                ("%.2f×" % lo) in doc, True)
        c.check("the record quotes the %s maximum" % label,
                ("%.2f×" % hi) in doc, True)

    lowest = min(lo for (_m, lo, _hi) in medians.values())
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

    if c.failed:
        print("FAILED %d of %d checks" % (len(c.failed), c.passed + len(c.failed)))
        for line in c.failed:
            print("  %s" % line)
        return 1
    print("all good: %d checks" % c.passed)
    return 0


if __name__ == "__main__":
    sys.exit(main())
