#!/usr/bin/env python3
"""Check the value-type record against its own raw output.

The record (results/2026-12-13/value-types.md) quotes the number of
cases, how many agree, and the BSON type of every value mongod answers.
This script re-derives every one of those numbers from the raw probe
output and fails if any of them has drifted.

Usage:
  check_value_types.py [--results-dir scripts/perf-campaign/results/2026-12-13]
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


def types_only(text):
    """The answer with every number replaced: the shape, not the value."""
    return re.sub(r"\d+(\.\d+)?", "#", text)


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
        default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "results", "2026-12-13"),
    )
    args = ap.parse_args()

    raw_path = os.path.join(args.results_dir, "value-types-raw.txt")
    doc_path = os.path.join(args.results_dir, "value-types.md")
    for path in (raw_path, doc_path):
        if not os.path.exists(path):
            print("MISSING %s" % path)
            return 1

    cases = parse_raw(raw_path)
    doc = open(doc_path).read()
    c = Checker()

    c.check("cases measured", len(cases), 10)
    c.check("every case has a verdict", sum(1 for case in cases if case["verdict"] is None), 0)
    agree = [case for case in cases if case["verdict"] == "agree"]
    differ = [case for case in cases if case["verdict"] == "differs"]
    c.check("cases that agree", len(agree), 10)
    c.check("cases that differ", len(differ), 0)

    # KryptonDB answers mongod on every case. The latency counters
    # count the HOST's operations, so only their TYPE is comparable.
    for case in cases:
        if "latencyStats" in case["title"]:
            c.check(
                "KryptonDB answers the shape of %r" % case["title"],
                types_only(case["answers"].get("kryptondb", "")),
                types_only(case["answers"].get("mongod", "")),
            )
        else:
            c.check(
                "KryptonDB answers %r" % case["title"],
                case["answers"].get("kryptondb"),
                case["answers"].get("mongod"),
            )

    # The percentile and the median are doubles, whatever the input is.
    for case in cases:
        if case["title"].startswith("$percentile of") or case["title"].startswith("$median of"):
            answer = case["answers"].get("kryptondb", "")
            c.check(
                "%s is a double" % case["title"],
                "double:" in answer,
                True,
            )

    # The counters are numbers.
    for title in ("$collStats' latencyStats counters", "$indexStats' accesses.ops"):
        found = {case["title"]: case for case in cases}.get(title)
        c.check("the case %r is measured" % title, found is not None, True)
        if found:
            answer = found["answers"]["kryptondb"]
            c.check(
                "%s has no three-field counter" % title,
                "document:{high" in answer,
                False,
            )
            c.check(
                "%s counts in int64" % title,
                "int64:" in answer,
                True,
            )

    for number in ("10",):
        c.check("record quotes %s" % number, number in doc, True)

    for failure in c.failed:
        print("FAIL %s" % failure)
    print("%d checks passed, %d failed" % (c.passed, len(c.failed)))
    return 1 if c.failed else 0


if __name__ == "__main__":
    raise SystemExit(main())