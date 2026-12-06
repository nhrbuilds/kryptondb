#!/usr/bin/env python3
"""Check the OPERATOR ERROR MESSAGES record against its own raw output.

The record (results/2026-12-06/operator-errors.md) states what mongod
answers when an update modifier refuses a write: the code it carries
and the words it uses. This script re-derives every number and every
answer the record quotes from the raw probe output, and fails if any
of them has drifted.

Every case is closed. The two that measure the PATH rule -- a
write whose path cannot be created -- were owned by the path-rule
mechanism, which has now closed them; they are pinned here too, and
KryptonDB answers them the way mongod does.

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
CASES = 74
ROWS = 222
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

# The refusals of the update's PARSER: mongod's own code and its own
# words, one by one.
PARSED = {
    "push_each_not_an_array": (
        2,
        "The argument to $each in $push must be an array but it was of type: int",
    ),
    "addtoset_each_not_an_array": (
        14,
        "The argument to $each in $addToSet must be an array but it was of type int",
    ),
    "pullall_argument_not_an_array": (
        2,
        "$pullAll requires an array argument but was given a int",
    ),
    "pop_not_one_or_minus_one": (9, "$pop expects 1 or -1, found: 2"),
    "pop_value_not_a_number": (9, "Expected a number in: f: \"x\""),
    "bit_value_not_a_document": (
        2,
        "The $bit modifier is not compatible with a int. You must pass in an"
        " embedded document: {$bit: {field: {and/or/xor: #}}",
    ),
    "bit_argument_not_an_integer": (
        2,
        "The $bit modifier field must be an Integer(32/64 bit); a 'string'"
        " is not supported here: {and: \"x\"}",
    ),
    "currentdate_value_not_a_boolean": (
        2,
        "int is not valid type for $currentDate. Please use a boolean"
        " ('true') or a $type expression ({$type: 'timestamp/date'}).",
    ),
    "rename_target_not_a_string": (
        2,
        "The 'to' field for $rename must be a string: f: 5",
    ),
    "unknown_modifier": (
        9,
        "Unknown modifier: $bogus. Expected a valid update modifier or"
        " pipeline-style update specified as an array",
    ),
    "pull_with_an_unknown_condition": (
        2,
        "unknown top level operator: $bogus. If you have a field name that"
        " starts with a '$' symbol, consider using $getField or $setField.",
    ),
}

# The two rows the PATH rule owns. They were open when this record
# was written; the path-rule mechanism (path-rule.md) closes them, so
# KryptonDB answers them the way mongod does.
PATH = {
    "set_into_a_scalar": (
        28,
        "Plan executor error during update :: caused by :: Cannot create"
        " field 'b' in element {a: 5}",
    ),
    "inc_into_a_scalar": (
        28,
        "Plan executor error during update :: caused by :: Cannot create"
        " field 'b' in element {a: 5}",
    ),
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

    # The two references agree on every case.
    for case in data["cases"]:
        c.check("%s mongo8 == mongo9" % case,
                by[case]["mongo8.3.9"], by[case]["mongo9.0.8"])

    # Every case but the two the path rule owns: KryptonDB answers the
    # MongoDB 9.0 reference.
    closed = [case for case in data["cases"] if case not in PATH]
    c.check("closed cases", len(closed), CASES - len(PATH))
    for case in closed:
        c.check("%s kryptondb == mongo9" % case,
                by[case]["kryptondb"], by[case]["mongo9.0.8"])

    # The two path rows: mongod's answer is the one the record quotes,
    # and KryptonDB answers it too (the path-rule mechanism closed
    # them).
    for case, expected in sorted(PATH.items()):
        c.check("%s mongo9" % case, by[case]["mongo9.0.8"], expected)
        c.check("%s kryptondb" % case, by[case]["kryptondb"], expected)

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
    for number in ("74", "222", "17"):
        c.check("record quotes %s" % number, number in doc, True)
    for phrase in ("in document {_id: 1}",
                   "Cannot apply $addToSet to non-array field",
                   "during findAndModify",
                   "Unknown modifier: $bogus"):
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