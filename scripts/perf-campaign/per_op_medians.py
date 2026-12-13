#!/usr/bin/env python3
"""The per-row medians of the three per-op runs, as one table.

Reads `per-op-run{1,2,3}.md` and writes `per-op-matrix-raw.md`: for every row,
the kryptondb and mongod values of the run whose ratio is the median and the
median, minimum and maximum ratio across the three runs, so the pair a reader
sees is a measurement whose own ratio is the one printed beside it. The per-op
checker re-derives the same numbers from the same runs, so the table cannot
drift from them.

Usage: per_op_medians.py [--results-dir scripts/perf-campaign/results/2026-12-13]
"""
from __future__ import annotations

import argparse
import os
import re
import statistics
import sys


ROW = re.compile(r"^\| (small|medium|huge) \| (.+?) \| (.+?) \| (.+?) \| (.+?) \|$")


def parse(path: str) -> dict:
    rows = {}
    for line in open(path):
        m = ROW.match(line.strip())
        if not m:
            continue
        scale, name, kdb, mongo, ratio = m.groups()
        rows[(scale, name.strip())] = (kdb.strip(), mongo.strip(),
                                     float(re.match(r"([0-9.]+)", ratio.strip()).group(1)))
    return rows


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default=os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                         "results", "2026-12-09"))
    args = ap.parse_args()
    runs = [parse(os.path.join(args.results_dir, "per-op-run%d.md" % i)) for i in (1, 2, 3)]
    keys = sorted(runs[0])

    lines = ["| Scale | Workload | kryptondb | mongod 9.0.9 | median | min | max |",
             "|---:|---|---:|---:|---:|---:|---:|"]
    for key in keys:
        vals = [r[key][2] for r in runs if key in r]
        median = statistics.median(vals)
        near = min((r for r in runs if key in r), key=lambda r: abs(r[key][2] - median))
        kdb, mongo = near[key][0], near[key][1]
        lines.append("| %s | %s | %s | %s | %.2fx | %.2fx | %.2fx |"
                     % (key[0], key[1], kdb, mongo,
                        median, min(vals), max(vals)))
    out = "\n".join(lines) + "\n"
    path = os.path.join(args.results_dir, "per-op-matrix-raw.md")
    with open(path, "w") as fh:
        fh.write(out)
    print("wrote %s (%d rows)" % (path, len(keys)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
