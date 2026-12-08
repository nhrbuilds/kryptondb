#!/usr/bin/env python3
"""Check the scan-loop profile record against its own raw output.

The record (results/2026-12-08/scan-loop-profile.md) attributes the scan
loop's per-document cost to its stages, and quotes what the `$exists` fast
path bought. This script re-derives every number it quotes from the raw
log -- the median of each side's rounds, the ratio of those medians, and
the per-document cost -- so the record cannot drift from the measurement.

Usage:
  check_scan_loop_profile.py [--results-dir scripts/perf-campaign/results/2026-12-08]
"""
from __future__ import annotations

import argparse
import os
import re
import statistics
import sys


STAGES = [
    "engine count, no filter (iteration floor)",
    "engine count, {pad:{$exists:true}} (the scan)",
    "engine count, {i:{$ne:0}} (the index lane)",
    "raw: find_element(\"pad\") only",
    "raw: the byte matcher, {pad:{$exists:true}}",
    "raw: the byte matcher, {s:\"v0\"}",
]


class Checker:
    def __init__(self):
        self.passed = 0
        self.failed = []

    def check(self, name, actual, expected):
        if actual == expected:
            self.passed += 1
        else:
            self.failed.append("%s: expected %r, got %r" % (name, expected, actual))


def parse_raw(path):
    """The raw log -> {stage: {side: [ms, ...]}}."""
    runs = {}
    for line in open(path):
        m = re.match(r"^(.*?) \| (baseline|candidate) \| round (\d+) \| ([0-9.]+) ms \| ([0-9.]+) ns/doc$",
                     line.strip())
        if not m:
            continue
        stage, side, _round, ms, ns = m.groups()
        runs.setdefault(stage, {}).setdefault(side, []).append((float(ms), float(ns)))
    return runs


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default=os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                         "results", "2026-12-08"))
    args = ap.parse_args()

    raw_path = os.path.join(args.results_dir, "scan-loop-profile-raw.txt")
    if not os.path.exists(raw_path):
        print("MISSING %s" % raw_path)
        return 1
    doc_path = os.path.join(args.results_dir, "scan-loop-profile.md")
    if not os.path.exists(doc_path):
        print("MISSING %s" % doc_path)
        return 1
    runs = parse_raw(raw_path)
    doc = open(doc_path).read()

    c = Checker()

    for stage in STAGES:
        sides = runs.get(stage, {})
        if "baseline" not in sides or "candidate" not in sides:
            c.check("%s is measured on both sides" % stage, False, True)
            continue
        base = statistics.median(v[0] for v in sides["baseline"])
        cand = statistics.median(v[0] for v in sides["candidate"])
        ratio = base / cand
        base_ns = statistics.median(v[1] for v in sides["baseline"])
        cand_ns = statistics.median(v[1] for v in sides["candidate"])

        # the record quotes both medians, both per-document costs and the ratio
        c.check("the record quotes the %s baseline median" % stage,
                "%.1f ms" % base in doc, True)
        c.check("the record quotes the %s candidate median" % stage,
                "%.1f ms" % cand in doc, True)
        c.check("the record quotes the %s baseline cost" % stage,
                "%.1f ns/doc" % base_ns in doc, True)
        c.check("the record quotes the %s candidate cost" % stage,
                "%.1f ns/doc" % cand_ns in doc, True)
        c.check("the record quotes the %s ratio" % stage,
                ("%.2fx" % ratio) in doc, True)

    if c.failed:
        print("FAILED %d of %d checks" % (len(c.failed), c.passed + len(c.failed)))
        for line in c.failed:
            print("  %s" % line)
        return 1
    print("all good: %d checks" % c.passed)
    return 0


if __name__ == "__main__":
    sys.exit(main())
