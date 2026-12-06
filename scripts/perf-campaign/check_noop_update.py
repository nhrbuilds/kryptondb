#!/usr/bin/env python3
"""
Check the NO-OP UPDATE record against its own raw output.

The record (results/2026-12-06/noop-update.md) states what mongod
reports for a write that leaves the document exactly as it was:
the statement matches the document (n) but changes nothing, so the
reply carries nModified 0. This script re-derives every one of
those claims from the raw probe output.

The expected answers below are the measured ones, taken from the
MongoDB 9.0 reference server run -- so the checker fails if the raw
output ever drifts from the record.

Usage:
  check_noop_update.py [--results-dir scripts/perf-campaign/results/2026-12-06]
"""
from __future__ import annotations

import argparse
import json
import os
import sys

# The numbers the record quotes.
CASES = 15

# The answer every case gives on the MongoDB 9.0 reference, and the
# answer KryptonDB gives: the same one.
EXPECTED = {
    "noop_set_field": (
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), x: int(1)}']",
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), x: int(1)}']"),
    "noop_set_nested": (
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), n: {a: int(1)}}']",
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), n: {a: int(1)}}']"),
    "noop_unset_absent": (
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), x: int(1)}']",
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), x: int(1)}']"),
    "noop_addtoset_existing": (
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), arr: [int(1)]}']",
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), arr: [int(1)]}']"),
    "push_existing": (
        "ok n=1 nModified=1 upsertedId=None stored=['{_id: int(1), arr: [int(1), int(1)]}']",
        "ok n=1 nModified=1 upsertedId=None stored=['{_id: int(1), arr: [int(1), int(1)]}']"),
    "noop_rename_absent": (
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), x: int(1)}']",
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), x: int(1)}']"),
    "noop_inc_zero": (
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), x: int(1)}']",
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), x: int(1)}']"),
    "set_type_change": (
        "ok n=1 nModified=1 upsertedId=None stored=['{_id: int(1), x: int(1)}']",
        "ok n=1 nModified=1 upsertedId=None stored=['{_id: int(1), x: int(1)}']"),
    "mixed_multi": (
        "ok n=1 nModified=1 upsertedId=None stored=['{_id: int(1), x: int(1)}', '{_id: int(2), x: int(3)}']",
        "ok n=1 nModified=1 upsertedId=None stored=['{_id: int(1), x: int(1)}', '{_id: int(2), x: int(3)}']"),
    "pipeline_same": (
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), x: int(1)}']",
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), x: int(1)}']"),
    "pipeline_reorder": (
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), x: int(1)}']",
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), x: int(1)}']"),
    "pipeline_addfields_same": (
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), x: int(1)}']",
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), x: int(1)}']"),
    "replacement_same": (
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), x: int(1)}']",
        "ok n=1 nModified=0 upsertedId=None stored=['{_id: int(1), x: int(1)}']"),
    "replacement_reordered": (
        "ok n=1 nModified=1 upsertedId=None stored=['{_id: int(1), b: int(2), a: int(1)}']",
        "ok n=1 nModified=1 upsertedId=None stored=['{_id: int(1), b: int(2), a: int(1)}']"),
    "upsert_plain": (
        "ok n=1 nModified=0 upsertedId=int(5) stored=['{_id: int(5), v: int(2)}']",
        "ok n=1 nModified=0 upsertedId=int(5) stored=['{_id: int(5), v: int(2)}']"),
}


class Checker:
    def __init__(self):
        self.passed = 0
        self.failed = []

    def check(self, name, actual, expected):
        if actual == expected:
            self.passed += 1
        else:
            self.failed.append(
                "%s: expected %r, raw says %r" % (name, expected, actual)
            )


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument(
        "--results-dir",
        default="scripts/perf-campaign/results/2026-12-06",
    )
    args = ap.parse_args()
    raw = os.path.join(args.results_dir, "noop-update-raw.json")
    if not os.path.exists(raw):
        print("missing raw output: %s" % raw)
        return 1
    with open(raw, encoding="utf-8") as handle:
        data = json.load(handle)
    by = {}
    for row in data["rows"]:
        by.setdefault(row["case"], {})[row["server"]] = row["line"]
    checker = Checker()
    checker.check("case count", len(by), CASES)

    # Every case, the verdict: KryptonDB answers the MongoDB 9.0
    # reference (the shape the release implements).
    verdicts = {}
    for case in data["cases"]:
        m8 = by[case]["mongo8.3.9"]
        m9 = by[case]["mongo9.0.8"]
        kdb = by[case]["kryptondb"]
        if kdb == m9:
            verdict = "matches-9.0"
        elif kdb == m8:
            verdict = "matches-8.3.9"
        else:
            verdict = "differs"
        verdicts[verdict] = verdicts.get(verdict, 0) + 1
    checker.check("matches 9.0 count", verdicts.get("matches-9.0", 0), CASES)
    checker.check("matches 8.3.9 count", verdicts.get("matches-8.3.9", 0), 0)
    checker.check("differs count", verdicts.get("differs", 0), 0)

    # The expected table, case by case: the 9.0 answer and
    # KryptonDB own answer.
    for case, (mongo, kdb) in EXPECTED.items():
        if case not in by:
            checker.check("%s present" % case, False, True)
            continue
        checker.check(
            "%s mongo9", by[case]["mongo9.0.8"], mongo
        )
        checker.check(
            "%s kryptondb", by[case]["kryptondb"], kdb
        )

    # The nModified every case reports, one by one: the record
    # quotes them.
    for case, (mongo, _kdb) in EXPECTED.items():
        if "nModified=" not in mongo:
            continue
        for line in (by[case]["mongo9.0.8"], by[case]["kryptondb"]):
            checker.check(
                "%s nModified" % case,
                line.split("nModified=")[1].split(" ")[0],
                mongo.split("nModified=")[1].split(" ")[0],
            )

    print("checks: %d passed, %d failed" % (checker.passed, len(checker.failed)))
    for failure in checker.failed:
        print("  FAIL %s" % failure)
    return 1 if checker.failed else 0


if __name__ == "__main__":
    sys.exit(main())