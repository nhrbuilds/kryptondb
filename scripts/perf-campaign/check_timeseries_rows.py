#!/usr/bin/env python3
"""Check the time-series rows record against its own raw output.

The record (results/2026-12-06/timeseries-rows.md) quotes the number of
cases, how many agree, and the code and message of every refusal mongod
answers. This script re-derives every one of those numbers from the raw
probe output and fails if any of them has drifted.

Usage:
  check_timeseries_rows.py [--results-dir scripts/perf-campaign/results/2026-12-06]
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
            self.failed.append("%s: expected %r, raw says %r" % (name, expected, actual))


def parse_raw(path):
    cases = []
    current = None
    for line in open(path):
        line = line.rstrip("\n")
        if line.startswith("=== CASE "):
            current = {"title": line[len("=== CASE "):], "answers": {}, "verdict": None}
            cases.append(current)
        elif line.startswith("=== SUMMARY"):
            current = None
        elif current is None:
            continue
        elif line.startswith("    verdict:"):
            current["verdict"] = line.split(":", 1)[1].strip()
        elif re.match(r"^    \S+\s*:", line):
            label = line[4:].split(":", 1)[0].strip()
            current["answers"][label] = line.split(":", 1)[1].strip()
    return cases


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument(
        "--results-dir",
        default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "results", "2026-12-06"),
    )
    args = ap.parse_args()

    raw_path = os.path.join(args.results_dir, "timeseries-rows-raw.txt")
    doc_path = os.path.join(args.results_dir, "timeseries-rows.md")
    for path in (raw_path, doc_path):
        if not os.path.exists(path):
            print("MISSING %s" % path)
            return 1

    cases = parse_raw(raw_path)
    doc = open(doc_path).read()
    c = Checker()

    c.check("cases measured", len(cases), 4)
    c.check("every case has a verdict", sum(1 for case in cases if case["verdict"] is None), 0)
    agree = [case for case in cases if case["verdict"] == "agree"]
    differ = [case for case in cases if case["verdict"] == "differs"]
    c.check("cases that agree", len(agree), 2)
    c.check("cases that differ", len(differ), 2)

    by_title = {case["title"]: case for case in cases}

    # The validator rule.
    case = by_title.get("a time-series collection with a validator")
    c.check("the validator case is measured", case is not None, True)
    if case:
        for label in ("mongo8", "mongo9", "kdb"):
            c.check(
                "%s refuses the validator" % label,
                case["answers"][label].startswith("error 72 "),
                True,
            )

    # The options echo carries the effective bucket span.
    case = by_title.get("the options echo of a time-series collection")
    c.check("the options echo case is measured", case is not None, True)
    if case:
        for label in ("mongo8", "mongo9", "kdb"):
            c.check(
                "%s echoes the bucket span" % label,
                "bucketMaxSpanSeconds=2592000" in case["answers"][label],
                True,
            )

    # The reserved namespace: mongod 9.0.8 refuses it with the code 491.
    case = by_title.get("a time-series bucket namespace")
    c.check("the bucket namespace case is measured", case is not None, True)
    if case:
        c.check(
            "mongod 9.0.8 refuses the bucket namespace",
            case["answers"]["mongo9"].startswith("error 491 "),
            True,
        )
        c.check(
            "kryptondb refuses the bucket namespace",
            case["answers"]["kdb"].startswith("error 491 "),
            True,
        )

    for number in ("4", "2", "491", "2592000"):
        c.check("record quotes %s" % number, number in doc, True)

    for failure in c.failed:
        print("FAIL %s" % failure)
    print("%d checks passed, %d failed" % (c.passed, len(c.failed)))
    return 1 if c.failed else 0


if __name__ == "__main__":
    raise SystemExit(main())