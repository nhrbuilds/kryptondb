#!/usr/bin/env python3
"""Check the PATH RULE record against its own raw output.

The record (results/2026-12-06/path-rule.md) states what mongod
answers when a write's path cannot be used: the code it carries and
the words it uses. This script re-derives every number and every
answer the record quotes from the raw probe output, and fails if any
of them has drifted.

Usage:
  check_path_rule.py [--results-dir scripts/perf-campaign/results/2026-12-06]
"""
from __future__ import annotations

import argparse
import json
import os
import sys

# The number of cases the probe measures, and the number of rows it
# writes (one per case per server).
CASES = 26
ROWS = 78
SERVERS = ["mongo8.3.9", "mongo9.0.8", "kryptondb"]

# mongod's three sentences about a path that cannot be used, and the
# command each of them travels in.
CREATE = ("Plan executor error during update :: caused by :: Cannot"
          " create field '{leaf}' in element {element}")
TRAVERSE = ("Plan executor error during update :: caused by :: Cannot"
            " use the part ({leaf}) of ({path}) to traverse the element"
            " ({element})")
RENAME = ("Plan executor error during update :: caused by :: cannot use"
          " the part ({field} of {path}) to traverse the element"
          " ({element})")

# Every case, and the answer mongod gives it. A case whose answer is
# None is one mongod ACCEPTS.
EXPECTED = {
    "path_set_into_a_scalar": (28, CREATE.format(leaf="b", element="{a: 5}")),
    "path_inc_into_a_scalar": (28, CREATE.format(leaf="b", element="{a: 5}")),
    "path_mul_into_a_scalar": (28, CREATE.format(leaf="b", element="{a: 5}")),
    "path_min_into_a_scalar": (28, CREATE.format(leaf="b", element="{a: 5}")),
    "path_max_into_a_scalar": (28, CREATE.format(leaf="b", element="{a: 5}")),
    "path_push_into_a_scalar": (28, CREATE.format(leaf="b", element="{a: 5}")),
    "path_addtoset_into_a_scalar": (28, CREATE.format(leaf="b", element="{a: 5}")),
    "path_bit_into_a_scalar": (28, CREATE.format(leaf="b", element="{a: 5}")),
    "path_currentdate_into_a_scalar": (28, CREATE.format(leaf="b", element="{a: 5}")),
    "path_pull_into_a_scalar": (28, TRAVERSE.format(leaf="b", path="a.b", element="{a: 5}")),
    "path_pullall_into_a_scalar": (28, TRAVERSE.format(leaf="b", path="a.b", element="{a: 5}")),
    "path_pop_into_a_scalar": (28, TRAVERSE.format(leaf="b", path="a.b", element="{a: 5}")),
    "path_unset_into_a_scalar": None,
    "path_setoninsert_into_a_scalar": None,
    "path_rename_source_into_a_scalar": (28, RENAME.format(field="a", path="a.b", element="{a: 5}")),
    "path_rename_target_into_a_scalar": (28, CREATE.format(leaf="c", element="{b: 5}")),
    "path_fam_set_into_a_scalar": (28, CREATE.format(leaf="b", element="{a: 5}").replace("during update", "during findAndModify")),
    "path_bulkwrite_set_into_a_scalar": (28, CREATE.format(leaf="b", element="{a: 5}")),
    "path_set_nested_scalar": (28, CREATE.format(leaf="c", element="{b: 5}")),
    "path_set_deep_over_a_scalar": (28, CREATE.format(leaf="b", element="{a: 5}")),
    "path_set_array_with_a_named_part": (28, CREATE.format(leaf="b", element="{a: [ { b: 1 } ]}")),
    "path_set_array_with_a_numeric_part": (28, CREATE.format(leaf="b", element="{0: 5}")),
    "path_set_array_of_documents": None,
    "path_set_a_numeric_part_of_a_scalar": (28, CREATE.format(leaf="0", element="{a: 5}")),
    "path_set_an_array_index": None,
    "path_set_a_missing_deep_path": None,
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
    raw_path = os.path.join(args.results_dir, "path-rule-raw.json")
    doc_path = os.path.join(args.results_dir, "path-rule.md")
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
    c.check("the record covers every case",
            sorted(data["cases"]) == sorted(EXPECTED), True)

    # The two references agree on every case.
    for case in data["cases"]:
        c.check("%s mongo8 == mongo9" % case,
                by[case]["mongo8.3.9"], by[case]["mongo9.0.8"])

    # mongod's own answer, quoted row by row.
    for case, expected in sorted(EXPECTED.items()):
        if expected is None:
            c.check("%s mongo9 accepts it" % case, by[case]["mongo9.0.8"][0], None)
            c.check("%s kryptondb accepts it" % case, by[case]["kryptondb"][0], None)
            continue
        c.check("%s mongo9" % case, by[case]["mongo9.0.8"], expected)
        c.check("%s kryptondb" % case, by[case]["kryptondb"], expected)

    # Every refusal carries the code 28.
    codes = {case: by[case]["kryptondb"][0] for case in EXPECTED
             if by[case]["kryptondb"][0] is not None}
    c.check("every refusal carries the code 28",
            set(codes.values()) == {28}, True)

    # The numbers the record states must be in the record.
    for number in ("26", "78"):
        c.check("record quotes %s" % number, number in doc, True)
    for phrase in ("Cannot create field 'b' in element {a: 5}",
                   "Cannot use the part (b) of (a.b) to traverse the element ({a: 5})",
                   "cannot use the part (a of a.b) to traverse the element ({a: 5})",
                   "during findAndModify",
                   "PathNotViable"):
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