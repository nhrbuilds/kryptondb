#!/usr/bin/env python3
"""Check the covered-find record against its own raw output.

The record (results/2026-12-08/covered-find.md) quotes three measured
shapes and the `explain` shape tally. This script re-derives every number it
quotes from the two raw files -- the medians, the ratios and the worst
rounds from `covered-find-raw.txt`, and the AGREE / DELIBERATE / DIVERGE
tally from `explain-shapes-raw.txt` -- so the record cannot drift from the
measurement.

Usage:
  check_covered_find.py [--results-dir scripts/perf-campaign/results/2026-12-08]
"""
from __future__ import annotations

import argparse
import os
import re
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


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default=os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                         "results", "2026-12-08"))
    args = ap.parse_args()

    bench_path = os.path.join(args.results_dir, "covered-find-raw.txt")
    explain_path = os.path.join(args.results_dir, "explain-shapes-raw.txt")
    doc_path = os.path.join(args.results_dir, "covered-find.md")
    for path in (bench_path, explain_path, doc_path):
        if not os.path.exists(path):
            print("MISSING %s" % path)
            return 1
    doc = open(doc_path).read()

    c = Checker()

    # -- the measurement --
    rows = 0
    for line in open(bench_path):
        m = re.match(r"^(.*?) :: kryptondb=([0-9.]+) ms mongod=([0-9.]+) ms "
                     r"ratio=([0-9.]+)x worst=([0-9.]+)x$", line.strip())
        if not m:
            continue
        rows += 1
        shape, kdb, mongo, ratio, worst = m.groups()
        c.check("the record quotes the %s kryptondb median" % shape,
                "%.1f ms" % float(kdb) in doc, True)
        c.check("the record quotes the %s mongod median" % shape,
                "%.1f ms" % float(mongo) in doc, True)
        c.check("the record quotes the %s ratio" % shape,
                ("%.2fx" % float(ratio)) in doc, True)
        c.check("the record quotes the %s worst round" % shape,
                ("%.2fx" % float(worst)) in doc, True)
    c.check("the harness measured five shapes", rows, 5)

    # -- the unbounded $ne shapes --
    ne_path = os.path.join(args.results_dir, "ne-unbounded-raw.txt")
    c.check("the unbounded raw file exists", os.path.exists(ne_path), True)
    if os.path.exists(ne_path):
        summary = 0
        for line in open(ne_path):
            m = re.match(r"^(.*?) :: kryptondb=([0-9.]+) ms mongod=([0-9.]+) ms "
                         r"ratio=([0-9.]+)x worst=([0-9.]+)x$", line.strip())
            if not m:
                continue
            summary += 1
            shape, kdb, mongo, ratio, worst = m.groups()
            c.check("the record quotes the unbounded %s kryptondb median" % shape,
                    "%.1f ms" % float(kdb) in doc, True)
            c.check("the record quotes the unbounded %s mongod median" % shape,
                    "%.1f ms" % float(mongo) in doc, True)
            c.check("the record quotes the unbounded %s ratio" % shape,
                    ("%.2fx" % float(ratio)) in doc, True)
            c.check("the record quotes the unbounded %s worst round" % shape,
                    ("%.2fx" % float(worst)) in doc, True)
        c.check("the unbounded harness measured three shapes", summary, 3)

    # -- the covered small-limit variants --
    var_path = os.path.join(args.results_dir, "covered-limit-variants-raw.txt")
    c.check("the covered-limit variants raw file exists", os.path.exists(var_path), True)
    if os.path.exists(var_path):
        variants = 0
        for line in open(var_path):
            m = re.match(r"^(.*?) :: kryptondb=([0-9.]+) us mongod=([0-9.]+) us "
                         r"ratio=([0-9.]+)x worst=([0-9.]+)x$", line.strip())
            if not m:
                continue
            variants += 1
            shape, _kdb, _mongo, ratio, worst = m.groups()
            c.check("the record quotes the %s ratio" % shape,
                    ("%.2f×" % float(ratio)) in doc, True)
            c.check("the record quotes the %s worst round" % shape,
                    ("%.2f×" % float(worst)) in doc, True)
        c.check("the variants harness measured six shapes", variants, 6)

    # -- the explain tally --
    agree = deliberate = diverge = 0
    for line in open(explain_path):
        if line.rstrip().endswith("| AGREE"):
            agree += 1
        elif line.rstrip().endswith("| DELIBERATE"):
            deliberate += 1
        elif line.rstrip().endswith("| DIVERGE"):
            diverge += 1
    c.check("no explain shape diverges", diverge, 0)
    c.check("the record quotes the agreeing shapes",
            "%d of %d agree" % (agree, agree + deliberate + diverge) in doc, True)
    c.check("the record quotes the case count",
            ("%d questions" % (agree + deliberate + diverge)) in doc, True)

    if c.failed:
        print("FAILED %d of %d checks" % (len(c.failed), c.passed + len(c.failed)))
        for line in c.failed:
            print("  %s" % line)
        return 1
    print("all good: %d checks" % c.passed)
    return 0


if __name__ == "__main__":
    sys.exit(main())
