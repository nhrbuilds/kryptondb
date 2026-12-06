#!/usr/bin/env python3
"""Check the OPERATOR ERROR MESSAGES record against its own raw output.

The record (results/2026-12-06/operator-errors.md) states what mongod
answers when an update modifier refuses a write: the code it carries
and the words it uses. This script re-derives every number and every
answer the record quotes from the raw probe output, and fails if any
of them has drifted.

Usage:
  check_operator_errors.py [--results-dir scripts/perf-campaign/results/2026-12-06]
"""
from __future__ import annotations

import argparse
import json
import os
import sys

# The number of cases the probe measures, and the number of rows it
# writes (one per case per server).
CASES = 61
ROWS = 183
SERVERS = ["mongo8.3.9", "mongo9.0.8", "kryptondb"]

# The type mongod names for every value the matrix stores, and whether
# the write is refused at all: the array type is the one value an
# array operator accepts.
TYPES = {
    "int": ("int", True),
    "long": ("long", True),
    "double": ("double", True),
    "decimal": ("decimal", True),
    "string": ("string", True),
    "bool": ("bool", True),
    "null": ("null", True),
    "object": ("object", True),
    "array": ("array", False),
    "date": ("date", True),
    "objectId": ("objectId", True),
    "binData": ("binData", True),
    "regex": ("regex", True),
    "timestamp": ("timestamp", True),
    "minKey": ("minKey", True),
    "maxKey": ("maxKey", True),
    "javascript": ("javascript", True),
}

# The two sentences mongod uses for the array operators, and the
# command each of them travels in.
PUSH = ("The field '{field}' must be an array but is of type {word}"
        " in document {{_id: 1}}")
ADDTOSET = ("Cannot apply $addToSet to non-array field. Field named"
            " '{field}' has non-array type {word}")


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
    raw_path = os.path.join(args.results_dir, "operator-errors-raw.json")
    doc_path = os.path.join(args.results_dir, "operator-errors.md")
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
        by.setdefault(row["case"], {})[row["server"]] = (row["code"], row["errmsg"])
    c.check("every case is measured on every server",
            all(sorted(by[case]) == sorted(SERVERS) for case in data["cases"]), True)

    # The two references agree on every case, and KryptonDB answers
    # the MongoDB 9.0 reference on every case.
    for case in data["cases"]:
        c.check("%s mongo8 == mongo9" % case,
                by[case]["mongo8.3.9"], by[case]["mongo9.0.8"])
        c.check("%s kryptondb == mongo9" % case,
                by[case]["kryptondb"], by[case]["mongo9.0.8"])

    # The type word of every refusal, one by one.
    for tname, (word, refused) in sorted(TYPES.items()):
        for op, sentence in (("push", PUSH), ("addtoset", ADDTOSET)):
            case = "%s_type_%s" % (op, tname)
            code, message = by[case]["mongo9.0.8"]
            if not refused:
                c.check("%s is accepted" % case, code, None)
                continue
            c.check("%s code" % case, code, 2)
            c.check("%s message" % case, message,
                    "Plan executor error during update :: caused by :: "
                    + sentence.format(field="f", word=word))

    # The paths the two sentences name: $push names the WHOLE path
    # and prints the document, $addToSet names the LAST segment and
    # prints no document.
    code, message = by["push_nested_path"]["mongo9.0.8"]
    c.check("push_nested_path code", code, 2)
    c.check("push_nested_path message", message,
            "Plan executor error during update :: caused by :: "
            + PUSH.format(field="a.b", word="int"))
    code, message = by["addtoset_nested_path"]["mongo9.0.8"]
    c.check("addtoset_nested_path code", code, 2)
    c.check("addtoset_nested_path message", message,
            "Plan executor error during update :: caused by :: "
            + ADDTOSET.format(field="b", word="int"))

    # The `_id` itself, and a document `_id` in the printed document.
    code, message = by["push_id"]["mongo9.0.8"]
    c.check("push_id code", code, 2)
    c.check("push_id message", message,
            "Plan executor error during update :: caused by :: "
            + PUSH.format(field="_id", word="int"))
    code, message = by["push_doc_id"]["mongo9.0.8"]
    c.check("push_doc_id code", code, 2)
    c.check("push_doc_id message", message,
            "Plan executor error during update :: caused by :: The field"
            " '_id' must be an array but is of type object in document"
            " {_id: { a: 1 }}")

    # The command that refuses names the plan executor.
    code, message = by["fam_push_type"]["mongo9.0.8"]
    c.check("fam_push_type code", code, 2)
    c.check("fam_push_type names findAndModify",
            message.startswith("Plan executor error during findAndModify ::"
                               " caused by :: "), True)
    code, message = by["bulkwrite_push_type"]["mongo9.0.8"]
    c.check("bulkwrite_push_type code", code, 2)
    c.check("bulkwrite_push_type names update",
            message.startswith("Plan executor error during update ::"
                               " caused by :: "), True)

    # The numbers the record states must be in the record.
    for number in ("61", "183", "17"):
        c.check("record quotes %s" % number, number in doc, True)
    for phrase in ("in document {_id: 1}",
                   "Cannot apply $addToSet to non-array field",
                   "during findAndModify"):
        c.check("record quotes %r" % phrase, phrase in doc, True)

    print("checks passed: %d" % c.passed)
    if c.failed:
        for line in c.failed:
            print("FAILED  %s" % line)
        return 1
    print("FAILED  0")
    return 0


if __name__ == "__main__":
    sys.exit(main())