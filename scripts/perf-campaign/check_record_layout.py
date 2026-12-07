#!/usr/bin/env python3
"""Check the RECORD LAYOUT record against its own raw output.

The record (results/2026-12-06/record-layout.md) states the field order
mongod keeps a stored document in, and the no-op accounting of a
replacement. This script re-derives every number and every answer the
record quotes from the raw probe output, and fails if any of them has
drifted.

Usage:
  check_record_layout.py [--results-dir scripts/perf-campaign/results/2026-12-06]
"""
from __future__ import annotations

import argparse
import json
import os
import sys

# The number of cases the probe measures, and the number of rows it
# writes (one per case per server).
CASES = 21
ROWS = 63
SERVERS = ["mongo8.3.9", "mongo9.0.8", "kryptondb"]

# Every case, and the field order mongod keeps the record in. The `_id`
# comes first, and the other fields keep the order the write carried them
# in.
EXPECTED = {
    "insert_id_first": ["_id", "z", "a"],
    "insert_id_middle": ["_id", "z", "a"],
    "insert_id_last": ["_id", "z", "a"],
    "insert_no_id": ["_id", "z", "a"],
    "replace_id_first": ["_id", "a", "b"],
    "replace_reorder": ["_id", "b", "a"],
    "replace_id_middle": ["_id", "a", "b"],
    "replace_id_last": ["_id", "a", "b"],
    "replace_no_id": ["_id", "b", "a"],
    "replace_empty": ["_id"],
    "replace_one_field_no_id": ["_id", "a"],
    "replace_two_field_no_id": ["_id", "a"],
    "upsert_replacement": ["_id", "b", "a"],
    "upsert_replacement_with_id": ["_id", "b", "a"],
    "upsert_operator": ["_id", "k", "q"],
    # The two references DISAGREE here: mongod 8.3.9 keeps the upsert base
    # document's filter fields sorted (a, b) and mongod 9.0.8 keeps them in
    # the order the filter carried them (b, a). The row is recorded as an
    # upstream difference, and kryptondb follows 9.0.8.
    "upsert_operator_two_fields": ["_id", "b", "a", "q"],
    "set_appends": ["_id", "a", "n"],
    "unset_removes": ["_id", "x"],
    "rename_keeps_the_position": ["_id", "y", "w"],
    "pipeline_appends": ["_id", "a", "z"],
    "find_and_modify_replacement": ["_id", "b", "a"],
}

# The no-op accounting of a replacement: (nModified on the first write,
# nModified on the second). A replacement that leaves the record exactly as
# it was counts as no modification; a replacement that moves a field counts
# as one, every time.
NMOD = {
    "replace_id_first": (0, 0),
    "replace_reorder": (1, 0),
    "replace_id_middle": (1, 1),
    "replace_id_last": (1, 1),
    "replace_no_id": (1, 1),
    "replace_empty": (0, 0),
    "replace_one_field_no_id": (1, 1),
    "replace_two_field_no_id": (1, 1),
}

# The rows this record does NOT close, and why. They are named, not
# skipped: the checker holds kryptondb to the answer mongod 9.0.8 gives, and
# the record says which rows those are and why.
OPEN_EMPTY = "replace_empty"
OPEN_UPSTREAM = "upsert_operator_two_fields"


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
        default=os.path.join(os.path.dirname(os.path.abspath(__file__)),
                             "results", "2026-12-06"),
    )
    args = ap.parse_args()
    raw_path = os.path.join(args.results_dir, "record-layout-raw.json")
    doc_path = os.path.join(args.results_dir, "record-layout.md")
    for path in (raw_path, doc_path):
        if not os.path.exists(path):
            print("MISSING %s" % path)
            return 1

    with open(raw_path, encoding="utf-8") as handle:
        data = json.load(handle)
    doc = open(doc_path, encoding="utf-8").read()
    c = Checker()

    c.check("case count", len(data["cases"]), CASES)
    c.check("row count", len(data["rows"]), ROWS)
    by = {}
    for row in data["rows"]:
        by.setdefault(row["case"], {})[row["server"]] = row
    c.check("every case is measured on every server",
            all(sorted(by[case]) == sorted(SERVERS) for case in data["cases"]), True)
    c.check("the record covers every case",
            sorted(data["cases"]) == sorted(EXPECTED), True)

    # The field order mongod keeps the record in, quoted row by row.
    for case, expected in sorted(EXPECTED.items()):
        c.check("%s mongo9" % case, by[case]["mongo9.0.8"].get("order"), expected)
        c.check("%s kryptondb" % case, by[case]["kryptondb"].get("order"), expected)

    # The two references agree on every case but the one named below.
    for case in data["cases"]:
        if case == OPEN_UPSTREAM:
            continue
        c.check("%s mongo8 == mongo9" % case,
                by[case]["mongo8.3.9"].get("order"),
                by[case]["mongo9.0.8"].get("order"))

    # The no-op accounting of a replacement, quoted row by row.
    for case, expected in sorted(NMOD.items()):
        for server in ("mongo9.0.8", "kryptondb"):
            row = by[case][server]
            c.check("%s %s nmod" % (case, server),
                    (row.get("nmod"), row.get("nmod2")), expected)

    # The findAndModify reply carries the record as it is stored.
    c.check("findAndModify value order mongo9",
            by["find_and_modify_replacement"]["mongo9.0.8"].get("value_order"),
            ["_id", "b", "a"])
    c.check("findAndModify value order kryptondb",
            by["find_and_modify_replacement"]["kryptondb"].get("value_order"),
            ["_id", "b", "a"])

    # The rows this record does not close are named in the record.
    for case in (OPEN_EMPTY, OPEN_UPSTREAM):
        c.check("the record names %s" % case, case in doc, True)
    c.check("the record names the empty replacement refusal",
            "update document must not be empty" in doc, True)
    c.check("the record names the upstream difference",
            "upstream" in doc.lower(), True)

    # The numbers the record states must be in the record.
    for number in ("21", "63"):
        c.check("record quotes %s" % number, number in doc, True)

    print("checks passed: %d" % c.passed)
    if c.failed:
        for line in c.failed:
            print("FAILED  %s" % line)
        return 1
    print("FAILED  0")
    return 0


if __name__ == "__main__":
    sys.exit(main())
