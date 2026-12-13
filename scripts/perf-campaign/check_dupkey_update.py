#!/usr/bin/env python3
"""Check the DUPLICATE KEY record against its own raw output.

The record (results/2026-12-13/dupkey-update.md) states what mongod
reports when a write violates a unique index, on every path that can
violate one: the insert path, the update path (the upsert and the
rewrite of an existing document), findAndModify, and the bulkWrite
command. This script re-derives every one of those claims from the raw
probe output.

The expected answers below are the measured ones, taken from the reference
mongod 9.0.9 run -- so the checker fails if the raw output ever drifts from
the record.

Usage:
  check_dupkey_update.py [--results-dir scripts/perf-campaign/results/2026-12-13]
"""
from __future__ import annotations

import argparse
import os
import sys

# The numbers the record quotes.
CASES = 7
MATCHES = 7
DIFFERS = 0

# The codes the record quotes: the duplicate key error's own code.
CODES = [11000]

EXPECTED = {
    "insert a duplicate key": (
        "code=11000 errmsg=E11000 duplicate key error collection: dupkey_probe.dup_0 index: k_1 dup key: { k: 1 } keyPattern=yes keyValue=yes",
        "code=11000 errmsg=E11000 duplicate key error collection: dupkey_probe.dup_0 index: k_1 dup key: { k: 1 } keyPattern=yes keyValue=yes"),
    "upsert into a duplicate key": (
        "code=11000 errmsg=Plan executor error during update :: caused by :: E11000 duplicate key error collection: dupkey_probe.dup_1 index: k_1 dup key: { k: 1 } keyPattern=yes keyValue=yes",
        "code=11000 errmsg=Plan executor error during update :: caused by :: E11000 duplicate key error collection: dupkey_probe.dup_1 index: k_1 dup key: { k: 1 } keyPattern=yes keyValue=yes"),
    "update a document into a duplicate key": (
        "code=11000 errmsg=Plan executor error during update :: caused by :: E11000 duplicate key error collection: dupkey_probe.dup_2 index: k_1 dup key: { k: 2 } keyPattern=yes keyValue=yes",
        "code=11000 errmsg=Plan executor error during update :: caused by :: E11000 duplicate key error collection: dupkey_probe.dup_2 index: k_1 dup key: { k: 2 } keyPattern=yes keyValue=yes"),
    "findAndModify upsert into a duplicate key": (
        "err 11000 Plan executor error during findAndModify :: caused by :: E11000 duplicate key error collection: dupkey_probe.dup_3 index: k_1 dup key: { k: 1 }",
        "err 11000 Plan executor error during findAndModify :: caused by :: E11000 duplicate key error collection: dupkey_probe.dup_3 index: k_1 dup key: { k: 1 }"),
    "findAndModify a document into a duplicate key": (
        "err 11000 Plan executor error during findAndModify :: caused by :: E11000 duplicate key error collection: dupkey_probe.dup_4 index: k_1 dup key: { k: 2 }",
        "err 11000 Plan executor error during findAndModify :: caused by :: E11000 duplicate key error collection: dupkey_probe.dup_4 index: k_1 dup key: { k: 2 }"),
    "bulkWrite an update into a duplicate key": (
        "err Plan executor error during update :: caused by :: E11000 duplicate key error collection: dupkey_probe.dup_5 index: k_1 dup key: { k: 2 }",
        "err Plan executor error during update :: caused by :: E11000 duplicate key error collection: dupkey_probe.dup_5 index: k_1 dup key: { k: 2 }"),
    "bulkWrite an insert into a duplicate key": (
        "err E11000 duplicate key error collection: dupkey_probe.dup_6 index: k_1 dup key: { k: 1 }",
        "err E11000 duplicate key error collection: dupkey_probe.dup_6 index: k_1 dup key: { k: 1 }"),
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
    """The raw file -> (order, rows). Each row is (case, mongod, kryptondb)."""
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
        if len(parts) != 3:
            continue
        order.append(parts[0])
        rows.append(tuple(parts))
    return order, rows


def code_of(answer):
    """The code of a refusal, or None when the write was accepted.

    Three shapes are measured: the writeError entry ("code=11000",
    "errmsg=..."), the command error ("err 11000 <message>") and the
    bulkWrite op entry ("err <message>", where the code rides in the
    message only).
    """
    if "code=" in answer:
        return int(answer.split("code=")[1].split(" ")[0])
    if answer.startswith("err "):
        rest = answer.split(" ", 2)
        if len(rest) > 1 and rest[1].isdigit():
            return int(rest[1])
        # The bulkWrite op entry names the code in its message only.
        if "E11000" in answer:
            return 11000
        return None
    return None


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default="scripts/perf-campaign/results/2026-12-13")
    args = ap.parse_args()
    raw = os.path.join(args.results_dir, "dupkey-update-raw.txt")
    if not os.path.exists(raw):
        print("missing raw output: %s" % raw)
        return 1

    order, rows = parse_raw(raw)
    checker = Checker()
    checker.check("case count", len(order), CASES)

    # Every case, the verdict: KryptonDB's answer against the reference one.
    verdicts = {}
    for case, mongo, kdb in rows:
        if kdb == mongo:
            verdict = "matches"
        else:
            verdict = "differs"
        verdicts[verdict] = verdicts.get(verdict, 0) + 1
    checker.check("matches count", verdicts.get("matches", 0), MATCHES)
    checker.check("differs count", verdicts.get("differs", 0), DIFFERS)
    checker.check("no other verdict",
                  sorted(v for v in verdicts
                         if v not in ("matches", "differs")),
                  [])

    # The expected table, case by case: the reference answer and KryptonDB's.
    for case, (mongo, kdb) in EXPECTED.items():
        if case not in order:
            checker.check("%s present" % case, False, True)
            continue
        checker.check("%s mongod" % case,
                      dict((r[0], r[1]) for r in rows)[case], mongo)
        checker.check("%s kryptondb" % case,
                      dict((r[0], r[2]) for r in rows)[case], kdb)

    # The codes of the whole measurement are exactly the ones the record
    # quotes.
    seen = set()
    for case, mongo, kdb in rows:
        for side in (mongo, kdb):
            code = code_of(side)
            if code is not None:
                seen.add(code)
    checker.check("the codes of the measurement", sorted(seen), sorted(CODES))

    print("checks: %d passed, %d failed" % (checker.passed, len(checker.failed)))
    for failure in checker.failed:
        print("  FAIL %s" % failure)
    return 1 if checker.failed else 0


if __name__ == "__main__":
    sys.exit(main())
