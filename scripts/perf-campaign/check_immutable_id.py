#!/usr/bin/env python3
"""Check the IMMUTABLE _ID record against its own raw output.

The record (results/2026-12-06/immutable-id.md) states what mongod
answers for every way a write can touch the primary key: 170 cases
measured on mongod 8.3.9 and on mongod 9.0.8, which agree on every
one of them, and what KryptonDB answers.

Three rows are the exception: the $push and $addToSet type errors
answer mongod code but not its wording, and that wording belongs to
the NEXT mechanism (the operator error messages). The record names
them, and this script checks that they are exactly those three and
that both answers are the ones the record quotes.

Usage:
  check_immutable_id.py [--results-dir scripts/perf-campaign/results/2026-12-06]
"""
from __future__ import annotations

import argparse
import json
import os
import re
import sys

# The number of cases the probe measures.
CASES = 170

# The number of cases KryptonDB answers exactly like the MongoDB 9.0
# reference.
MATCHING = 167

# The three rows the NEXT mechanism owns: mongod answer and
# KryptonDB answer, each as (code, message).
KNOWN_ROWS = {
    "push_scalar": (
        (
            2,
            "Plan executor error during update :: caused by :: The field '_id' must be an array but is of type int in document {_id: 1}",
        ),
        (2, "The field '_id' must be an array but is of type number"),
    ),
    "addtoset_scalar": (
        (
            2,
            "Plan executor error during update :: caused by :: Cannot apply $addToSet to non-array field. Field named '_id' has non-array type int",
        ),
        (2, "The field '_id' must be an array but is of type number"),
    ),
    "push_doc_id": (
        (
            2,
            "Plan executor error during update :: caused by :: The field '_id' must be an array but is of type object in document {_id: { a: 1 }}",
        ),
        (2, "The field '_id' must be an array but is of type object"),
    ),
}

# The writeError of a summary line: (code, message).
ERROR = re.compile(r"errs=\[\((\d+), (\d+), .(.*).\)\]")

# The code of a command error (findAndModify answers ok:0).
CMD_ERROR = re.compile(r"cmderr code=(\d+)")

# The code of a bulkWrite refusal, which rides in the cursor batch.
BATCH_CODE = re.compile(r"code: int\((\d+)\)")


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


def answer(line):
    """The (code, message) of a summary line that carries a writeError."""
    found = ERROR.search(line)
    if not found:
        return None
    return (int(found.group(1)), found.group(3))


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument(
        "--results-dir",
        default="scripts/perf-campaign/results/2026-12-06",
    )
    args = ap.parse_args()
    raw = os.path.join(args.results_dir, "immutable-id-raw.json")
    if not os.path.exists(raw):
        print("missing raw output: %s" % raw)
        return 1
    with open(raw, encoding="utf-8") as handle:
        data = json.load(handle)
    by = {}
    for row in data["rows"]:
        by.setdefault(row["case"], {})[row["server"]] = row["line"]
    checker = Checker()
    checker.check("case count", len(data["cases"]), CASES)

    # The two references agree on every case: the record quotes that.
    agree = 0
    matching = 0
    differing = []
    for case in data["cases"]:
        checker.check(
            "%s mongo8 == mongo9" % case,
            by[case]["mongo8.3.9"],
            by[case]["mongo9.0.8"],
        )
        if by[case]["mongo8.3.9"] == by[case]["mongo9.0.8"]:
            agree += 1
        if by[case]["kryptondb"] == by[case]["mongo9.0.8"]:
            matching += 1
        else:
            differing.append(case)
    checker.check("the references agree", agree, CASES)

    # Every case: KryptonDB answers the MongoDB 9.0 reference, except
    # the three rows the next mechanism owns.
    checker.check("matching count", matching, MATCHING)
    checker.check("differing cases", sorted(differing), sorted(KNOWN_ROWS))
    for case in data["cases"]:
        if case in KNOWN_ROWS:
            continue
        checker.check(
            "%s kryptondb" % case,
            by[case]["kryptondb"],
            by[case]["mongo9.0.8"],
        )

    # The known rows: both answers are the ones the record quotes.
    for case, (mongo, kdb) in KNOWN_ROWS.items():
        if case not in by:
            checker.check("%s present" % case, False, True)
            continue
        checker.check("%s mongo9" % case, answer(by[case]["mongo9.0.8"]), mongo)
        checker.check("%s kryptondb" % case, answer(by[case]["kryptondb"]), kdb)

    # The refusals the record quotes, one by one: the code each of
    # them carries.
    codes = {
        "set_id_i64_over_i32": 66,
        "set_sub_diff": 66,
        "set_sub_new": 66,
        "set_sub_scalar": 28,
        "unset_id_i32": 66,
        "rename_to_id": 66,
        "repl_id_str_over_i32": 66,
        "pipe_id_str_over_i32": 66,
        "upsert_conflict": 66,
        "insert_array_id": 53,
        "bulkwrite_array_id": 53,
        "fam_set_diff": 66,
        "fam_repl_array": 53,
    }
    for case, code in codes.items():
        if case not in by:
            checker.check("%s present" % case, False, True)
            continue
        line = by[case]["kryptondb"]
        found = answer(line)
        code_seen = found[0] if found else None
        if code_seen is None:
            # A command error, or a bulkWrite refusal in the cursor batch.
            for pattern in (CMD_ERROR, BATCH_CODE):
                hit = pattern.search(line)
                if hit:
                    code_seen = int(hit.group(1))
                    break
        checker.check("%s code" % case, code_seen, code)

    print("checks: %d passed, %d failed" % (checker.passed, len(checker.failed)))
    for failure in checker.failed:
        print("  FAIL %s" % failure)
    return 1 if checker.failed else 0


if __name__ == "__main__":
    sys.exit(main())
