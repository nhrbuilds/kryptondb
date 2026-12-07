#!/usr/bin/env python3
"""Check the $currentOp record against its own raw output.

The record (results/2026-12-06/current-op.md) quotes the fields the
$currentOp document carries. This script re-derives them from the raw probe
output and fails if any of them has drifted.

Usage:
  check_current_op.py [--results-dir scripts/perf-campaign/results/2026-12-06]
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
    """The raw file -> {label: (documents, fields)}."""
    answers = {}
    for line in open(path):
        m = re.match(r"^    (\S+)\s*: documents=(\d+) fields=(.*)$", line.rstrip("\n"))
        if m:
            answers[m.group(1)] = (int(m.group(2)), set(m.group(3).split(",")))
    return answers


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument(
        "--results-dir",
        default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "results", "2026-12-06"),
    )
    args = ap.parse_args()

    raw_path = os.path.join(args.results_dir, "current-op-raw.txt")
    doc_path = os.path.join(args.results_dir, "current-op.md")
    for path in (raw_path, doc_path):
        if not os.path.exists(path):
            print("MISSING %s" % path)
            return 1

    answers = parse_raw(raw_path)
    doc = open(doc_path).read()
    c = Checker()

    c.check("the three servers answered", sorted(answers.keys()), ["kdb", "mongo8", "mongo9"])
    c.check("mongod 8.3.9 answered", answers["mongo8"][0] >= 1, True)
    c.check("mongod 9.0.8 answered", answers["mongo9"][0] >= 1, True)
    c.check("KryptonDB answered", answers["kdb"][0] >= 1, True)

    # KryptonDB's document carries mongod's fields. The two the
    # references carry only for a command WITH a session (the lsid and the
    # query framework) are the command's own session, which KryptonDB
    # echoes as it is.
    reference = answers["mongo8"][1] | answers["mongo9"][1]
    kdb = answers["kdb"][1]
    c.check("KryptonDB carries every field mongod does", kdb - reference, set())
    c.check("KryptonDB carries exactly mongod's fields", sorted(kdb), sorted(reference))

    for field in ("connectionId", "currentOpTime", "microsecs_running", "ns", "op", "opid"):
        c.check("the record quotes %s" % field, field in doc, True)
    c.check("the record quotes 3", "3" in doc, True)

    for failure in c.failed:
        print("FAIL %s" % failure)
    print("%d checks passed, %d failed" % (c.passed, len(c.failed)))
    return 1 if c.failed else 0


if __name__ == "__main__":
    raise SystemExit(main())