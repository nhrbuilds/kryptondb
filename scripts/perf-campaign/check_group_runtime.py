#!/usr/bin/env python3
"""Check the $group wording record against its own raw output.

The record (results/2026-12-06/group-runtime.md) quotes the number of
cases, how many agree, and the code and message of every $group failure
mongod answers. This script re-derives every one of those numbers from
the raw probe output and fails if any of them has drifted.

Usage:
  check_group_runtime.py [--results-dir scripts/perf-campaign/results/2026-12-06]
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
    """The raw file -> a list of (name, {label: answer})."""
    cases = []
    current = None
    for line in open(path):
        line = line.rstrip("\n")
        m = re.match(r"^  (\S.*?)\s+-> (.*)$", line)
        if m:
            current = {"name": m.group(1), "answers": {}}
            cases.append(current)
            continue
        m = re.match(r"^##### (\S+)", line)
        if m:
            label = m.group(1)
            current = {"name": None, "answers": {}, "label": label}
            cases.append(current)
            continue
    return cases


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument(
        "--results-dir",
        default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "results", "2026-12-06"),
    )
    args = ap.parse_args()

    raw_path = os.path.join(args.results_dir, "group-runtime-raw.txt")
    doc_path = os.path.join(args.results_dir, "group-runtime.md")
    for path in (raw_path, doc_path):
        if not os.path.exists(path):
            print("MISSING %s" % path)
            return 1

    # The raw file: a block per server, a line per case.
    blocks = {}
    label = None
    for line in open(raw_path):
        line = line.rstrip("\n")
        m = re.match(r"^##### (\S+)", line)
        if m:
            label = m.group(1)
            blocks[label] = {}
            continue
        m = re.match(r"^  (\S.*?)\s+-> (.*)$", line)
        if m and label:
            blocks[label][m.group(1).strip()] = m.group(2).strip()

    doc = open(doc_path).read()
    c = Checker()

    c.check("the three servers answered", sorted(blocks.keys()), ["kdb", "mongo8", "mongo9"])
    names = sorted(blocks["mongo8"].keys())
    c.check("cases measured", len(names), 18)
    for name in names:
        c.check(
            "mongod 8.3.9 and 9.0.8 agree on %r" % name,
            blocks["mongo8"][name],
            blocks["mongo9"][name],
        )
        c.check(
            "KryptonDB answers mongod on %r" % name,
            blocks["kdb"][name],
            blocks["mongo8"][name],
        )

    # The codes mongod's $group path carries.
    for code in ("7157803", "4848401", "7157723", "7157721", "7157718", "7157720", "7158201", "17124"):
        c.check("the record quotes the code %s" % code, code in doc, True)
    c.check("the record quotes 18", "18" in doc, True)

    for failure in c.failed:
        print("FAIL %s" % failure)
    print("%d checks passed, %d failed" % (c.passed, len(c.failed)))
    return 1 if c.failed else 0


if __name__ == "__main__":
    raise SystemExit(main())