#!/usr/bin/env python3
"""Check the DUPLICATE KEY record against its own raw output.

The record (results/2026-12-06/dupkey-update.md) states what mongod
reports when a write violates a unique index, on every path that can
violate one: the insert path, the update path (the upsert and the
rewrite of an existing document), findAndModify, and the bulkWrite
command. This script re-derives every one of those claims from the raw
probe output.

The expected answers below are the measured ones, taken from the MongoDB
9.0 reference server's run -- so the checker fails if the raw output ever
drifts from the record.

Usage:
  check_dupkey_update.py [--results-dir scripts/perf-campaign/results/2026-12-06]
"""
from __future__ import annotations

import argparse
import os
import sys

# The numbers the record quotes.
CASES = 7
AGREE_9 = 7
AGREE_8 = 0
DIFFER = 0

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
                    default="scripts/perf-campaign/results/2026-12-06")
    args = ap.parse_args()
    raw = os.path.join(args.results_dir, "dupkey-update-raw.txt")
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

    # The codes of the whole measurement are exactly the ones the record
    # quotes.
    seen = set()
    for case, m8, m9, kdb in rows:
        for side in (m9, kdb):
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
