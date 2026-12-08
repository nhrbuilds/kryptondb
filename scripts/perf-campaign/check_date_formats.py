#!/usr/bin/env python3
"""Check the date-string record against its own raw output.

The measurement (scripts/perf-campaign/results/2026-12-06/date-formats-raw.txt) holds
131 date strings x 2 operators, each answered by mongod 8.3.9, mongod 9.0.8 and
KryptonDB. This script re-derives every number the record quotes from that raw
output and fails if any of them has drifted.

Usage: check_date_formats.py [--results-dir scripts/perf-campaign/results/2026-12-06]
"""
from __future__ import annotations

import argparse
import os
import re
import sys


def parse_raw(path):
    """The raw output as {label: {(operator, text): answer}} plus the case count."""
    answers = {}
    cases = {}
    label = None
    key = None
    for line in open(path):
        line = line.rstrip("\n")
        if line.startswith("=== CASE "):
            parts = line[len("=== CASE "):].split(" | ")
            label = parts[0]
            key = (parts[1], " | ".join(parts[2:]))
            cases[label] = cases.get(label, 0) + 1
        elif line.startswith("    answer:") and key is not None:
            answers.setdefault(label, {})[key] = line.split(":", 1)[1].strip()
    return answers, cases


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--results-dir",
                        default=os.path.join(os.path.dirname(__file__), "results",
                                                 "2026-12-06"))
    args = parser.parse_args()

    raw = os.path.join(args.results_dir, "date-formats-raw.txt")
    answers, cases = parse_raw(raw)

    mongod = answers.get("mongod", {})
    mongo9 = answers.get("mongo9", {})
    kdb = answers.get("kdb", {})

    failures = []
    for label in ("mongod", "mongo9", "kdb"):
        if cases.get(label) != 262:
            failures.append("the raw output holds %d %s cases, the record says 262"
                            % (cases.get(label, 0), label))

    # Where the two mongods disagree, the release follows 9.0.8.
    diverged = 0
    matched = 0
    for key, want in mongod.items():
        nine = mongo9.get(key)
        if nine != want:
            diverged += 1
            want = nine
        got = kdb.get(key)
        if got == want:
            matched += 1
        else:
            failures.append("%s %r: mongod says %r, KryptonDB says %r"
                            % (key[0], key[1], want, got))

    print("cases per server: %s" % cases)
    print("mongod 8.3.9 and 9.0.8 differ on: %d" % diverged)
    print("KryptonDB agrees with mongod on: %d of %d" % (matched, len(mongod)))

    for failure in failures:
        print("FAIL %s" % failure)
    if failures:
        print("%d failure(s)" % len(failures))
        return 1
    print("all good")
    return 0


if __name__ == "__main__":
    sys.exit(main())
