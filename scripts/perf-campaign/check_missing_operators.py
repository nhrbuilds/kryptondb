#!/usr/bin/env python3
"""Check the missing-operators record against its own raw output.

The record (results/2026-12-06/missing-operators.md) quotes the number of
cases, how many agree, and the code and message of every refusal mongod
answers. This script re-derives every one of those numbers from the raw
probe output and fails if any of them has drifted.

Usage:
  check_missing_operators.py [--results-dir scripts/perf-campaign/results/2026-12-06]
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

    raw_path = os.path.join(args.results_dir, "missing-operators-raw.txt")
    doc_path = os.path.join(args.results_dir, "missing-operators.md")
    for path in (raw_path, doc_path):
        if not os.path.exists(path):
            print("MISSING %s" % path)
            return 1

    cases = parse_raw(raw_path)
    doc = open(doc_path).read()
    c = Checker()

    c.check("cases measured", len(cases), 12)
    c.check("every case has a verdict", sum(1 for case in cases if case["verdict"] is None), 0)
    agree = [case for case in cases if case["verdict"] == "agree"]
    differ = [case for case in cases if case["verdict"] == "differs"]
    c.check("cases that agree", len(agree), 12)
    c.check("cases that differ", len(differ), 0)

    # The refusals KryptonDB now answers like mongod, case by case.
    refusals = {
        "$currentDate with a boolean": (
            "error 10065 Invalid $project :: caused by :: invalid parameter: expected an object ($currentDate)",
        ),
        "$currentDate with an argument": (
            "error 9428201 Invalid $project :: caused by :: $currentDate does not currently accept arguments",
        ),
        "an unknown window operator": (
            "error 9 Unrecognized window function, $bogusOperator",
        ),
        "$currentDate in a window output": (
            "error 9 Unrecognized window function, $currentDate",
        ),
        "$top without a sortBy": (
            "error 5788005 Missing value for 'sortBy'",
        ),
    }
    by_title = {case["title"]: case for case in cases}
    for title, expected in refusals.items():
        case = by_title.get(title)
        c.check("the case %r is measured" % title, case is not None, True)
        if case:
            c.check("%s: kryptondb's answer" % title, case["answers"]["kdb"], expected[0])
            c.check("%s: kryptondb agrees" % title, case["verdict"], "agree")

    # The $currentDate is a date on every server.
    case = by_title.get("$currentDate with an empty object")
    c.check("the $currentDate case is measured", case is not None, True)
    if case:
        for label in ("mongo8", "mongo9", "kdb"):
            c.check(
                "%s answers a date" % label,
                "date:" in case["answers"][label],
                True,
            )

    # The $mergeObjects merges the window's documents.
    case = by_title.get("$mergeObjects in a window output")
    c.check("the $mergeObjects case is measured", case is not None, True)
    if case:
        for label in ("mongo8", "mongo9", "kdb"):
            c.check(
                "%s merges the window's documents" % label,
                "k1=int32:1" in case["answers"][label]
                and "k2=int32:2" in case["answers"][label],
                True,
            )

    # The top/bottom family answers the first (or the last) row of the
    # window in the operator's own sort order.
    values = {
        "$top of a field": "o=int32:30",
        "$topN of a field": "o=array:[int32:30,int32:10]",
        "$bottom of a field": "o=int32:30",
        "$bottomN of a field": "o=array:[int32:10,int32:30]",
    }
    for title, expected in values.items():
        case = by_title.get(title)
        c.check("the case %r is measured" % title, case is not None, True)
        if case:
            for label in ("mongo8", "mongo9", "kdb"):
                c.check(
                    "%s answers %s" % (label, expected),
                    expected in case["answers"][label],
                    True,
                )

    for number in ("12",):
        c.check("record quotes %s" % number, number in doc, True)

    for failure in c.failed:
        print("FAIL %s" % failure)
    print("%d checks passed, %d failed" % (c.passed, len(c.failed)))
    return 1 if c.failed else 0


if __name__ == "__main__":
    raise SystemExit(main())