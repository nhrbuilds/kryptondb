#!/usr/bin/env python3
"""Check the bulkWrite COMMAND record against its own raw output.

The record (results/2026-12-06/bulkwrite.md) states what the bulkWrite
command does on every server: that its operations and its namespace table
are read from the wire's document sequences as well as from the body's
inline arrays, and what the answer of each case is. This script
re-derives every one of those claims from the raw probe output.

The expected answers below are the measured ones, taken from the MongoDB
9.0 reference server's run -- so the checker fails if the raw output ever
drifts from the record.

Usage:
  check_bulkwrite.py [--results-dir scripts/perf-campaign/results/2026-12-06]
"""
from __future__ import annotations

import argparse
import os
import sys

# The numbers the record quotes.
CASES = 9
AGREE_9 = 9
AGREE_8 = 0
DIFFER = 0

# The expected answers: the mongod 9.0.8 answer and KryptonDB's answer,
# case by case. They are the same: KryptonDB implements the 9.0 shape.
EXPECTED = {
    "inline insert": (
        "nErrors=0 nInserted=1 nMatched=0 nModified=0 nUpserted=0 nDeleted=0 op{idx=0 ok=1.0 n=1 upserted=None errmsg=None}",
        "nErrors=0 nInserted=1 nMatched=0 nModified=0 nUpserted=0 nDeleted=0 op{idx=0 ok=1.0 n=1 upserted=None errmsg=None}"),
    "inline update": (
        "nErrors=0 nInserted=0 nMatched=1 nModified=1 nUpserted=0 nDeleted=0 op{idx=0 ok=1.0 n=1 upserted=None errmsg=None}",
        "nErrors=0 nInserted=0 nMatched=1 nModified=1 nUpserted=0 nDeleted=0 op{idx=0 ok=1.0 n=1 upserted=None errmsg=None}"),
    "inline delete": (
        "nErrors=0 nInserted=0 nMatched=0 nModified=0 nUpserted=0 nDeleted=1 op{idx=0 ok=1.0 n=1 upserted=None errmsg=None}",
        "nErrors=0 nInserted=0 nMatched=0 nModified=0 nUpserted=0 nDeleted=1 op{idx=0 ok=1.0 n=1 upserted=None errmsg=None}"),
    "inline update into a duplicate _id": (
        "nErrors=1 nInserted=0 nMatched=0 nModified=0 nUpserted=0 nDeleted=0 op{idx=0 ok=0.0 n=0 upserted=None errmsg=Plan executor error during update :: caused by :: Performing an update on the path '_id' would modify the immutable field '_id'}",
        "nErrors=1 nInserted=0 nMatched=0 nModified=0 nUpserted=0 nDeleted=0 op{idx=0 ok=0.0 n=0 upserted=None errmsg=Plan executor error during update :: caused by :: Performing an update on the path '_id' would modify the immutable field '_id'}"),
    "client-level insert (document sequence)": (
        "client inserted=1 matched=0 modified=0 deleted=0 upserted=0",
        "client inserted=1 matched=0 modified=0 deleted=0 upserted=0"),
    "client-level update (document sequence)": (
        "client inserted=0 matched=1 modified=1 deleted=0 upserted=0",
        "client inserted=0 matched=1 modified=1 deleted=0 upserted=0"),
    "client-level delete (document sequence)": (
        "client inserted=0 matched=0 modified=0 deleted=1 upserted=0",
        "client inserted=0 matched=0 modified=0 deleted=1 upserted=0"),
    "client-level insert and update (document sequence)": (
        "client inserted=1 matched=0 modified=0 deleted=0 upserted=0",
        "client inserted=1 matched=0 modified=0 deleted=0 upserted=0"),
    "client-level insert into two namespaces (document sequence)": (
        "client inserted=2 matched=0 modified=0 deleted=0 upserted=0",
        "client inserted=2 matched=0 modified=0 deleted=0 upserted=0"),
}


class Checker:
    def __init__(self):
        self.passed = 0
        self.failed = []

    def check(self, name, actual, expected):
        if actual == expected:
            self.passed += 1
        else:
            self.failed.append("%s: expected %r, raw says %r"
                               % (name, expected, actual))


def parse_raw(path):
    """The raw file -> (order, rows). Each row is (case, mongo8, mongo9, kdb)."""
    rows = []
    order = []
    inside = False
    for line in open(path, encoding="utf-8"):
        line = line.rstrip(chr(10))
        if line.startswith("# case | "):
            inside = True
            continue
        if not inside or not line.strip():
            continue
        if line.startswith("#"):
            continue
        parts = [p.strip() for p in line.split(" | ")]
        if len(parts) != 4:
            continue
        order.append(parts[0])
        rows.append(tuple(parts))
    return order, rows


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default="scripts/perf-campaign/results/2026-12-06")
    args = ap.parse_args()
    raw = os.path.join(args.results_dir, "bulkwrite-raw.txt")
    if not os.path.exists(raw):
        print("missing raw output: %s" % raw)
        return 1

    order, rows = parse_raw(raw)
    checker = Checker()
    checker.check("case count", len(order), CASES)

    # Every case, the verdict: KryptonDB answers the MongoDB 9.0 reference
    # (the shape the release implements), so the verdicts are counted
    # against the 9.0 column.
    verdicts = {}
    for case, m8, m9, kdb in rows:
        if kdb == m9:
            verdict = "matches-9.0"
        elif kdb == m8:
            verdict = "matches-8.3.9"
        else:
            verdict = "differs"
        verdicts[verdict] = verdicts.get(verdict, 0) + 1
    checker.check("matches 9.0 count", verdicts.get("matches-9.0", 0), AGREE_9)
    checker.check("matches 8.3.9 count", verdicts.get("matches-8.3.9", 0),
                  AGREE_8)
    checker.check("differs count", verdicts.get("differs", 0), DIFFER)
    checker.check("no other verdict",
                  sorted(v for v in verdicts
                         if v not in ("matches-9.0", "matches-8.3.9", "differs")),
                  [])

    # The expected table, case by case: the 9.0 answer and KryptonDB's.
    for case, (mongo, kdb) in EXPECTED.items():
        if case not in order:
            checker.check("%s present" % case, False, True)
            continue
        checker.check("%s mongo9" % case,
                      dict((r[0], r[2]) for r in rows)[case], mongo)
        checker.check("%s kryptondb" % case,
                      dict((r[0], r[3]) for r in rows)[case], kdb)

    print("checks: %d passed, %d failed" % (checker.passed, len(checker.failed)))
    for failure in checker.failed:
        print("  FAIL %s" % failure)
    return 1 if checker.failed else 0


if __name__ == "__main__":
    sys.exit(main())
