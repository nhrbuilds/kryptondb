#!/usr/bin/env python3
"""Check the text index `weights` record against its own raw output.

The record (results/2026-12-06/text-weights.md) states mongod 8.3.9's
contract for the `weights` option of a text index: which values it refuses,
with which code and message, how it converts an accepted weight and what it
echoes back in listIndexes. This script re-derives every one of those claims
from the raw probe output, checks the case counts the record quotes, and
checks that the divergences the record still lists really are divergences.

Usage:
  check_text_weights.py [--results-dir scripts/perf-campaign/results/2026-12-06]
"""
from __future__ import annotations

import argparse
import os
import re
import sys

# The numbers the record quotes. They are re-derived from the raw output
# below, so a record that drifted from the measurement fails here.
CASES = 59
AGREE = 52
REFUSES_DIFFER = 6
ONE_REFUSES = 1
ECHO_DIFFERS = 0

# The conversion of an accepted weight, as mongod 8.3.9 does it: the
# weight mongod stores and echoes.
CONVERSIONS = {
    "conversion_int32": 5,
    "conversion_int64": 7,
    "conversion_double_1p5": 1,
    "conversion_double_99p5": 99,
    "conversion_decimal_2p5": 2,
    "conversion_decimal_3p5": 4,
}

# A weight outside the exclusive interval (0, 100000): the value mongod
# reports is the CONVERTED one.
RANGES = {
    "range_zero": 0,
    "range_negative": -1,
    "range_over": 100000,
    "range_int64_saturates": 2147483647,
    "range_int64_negative_saturates": -2147483648,
    "range_decimal_99999p5": 100000,
    "range_double_nan": 0,
    "conversion_decimal_0p5": 0,
}

# The echo: the weight map mongod reports.
ECHOES = {
    "echo_default": [("t", 1)],
    "echo_partial": [("a", 1), ("b", 7)],
    "echo_field_outside_the_key": [("t", 1), ("zzz", 5)],
    "echo_sorted_by_field_name": [("a", 2), ("b", 1), ("z", 1)],
}

# The cases the record lists as divergences.
OPEN_ITEMS = [
    "order_type_without_a_key",
    "order_type_without_a_name",
    "order_non_text_with_an_empty_name",
    "order_bad_language_and_a_bad_weight",
    "a_bad_language_on_a_non_text_index",
    "type_binData",
    "member_binData",
]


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
    """The raw file -> (order, cases)."""
    cases = {}
    order = []
    current = None
    keys = ("verdict", "spec", "mongo", "kdb", "mongo-weights", "kdb-weights",
            "mongo-key", "kdb-key")
    for line in open(path):
        line = line.rstrip("\n")
        if line.startswith("=== CASE "):
            current = {"title": line[len("=== CASE "):]}
            cases[current["title"]] = current
            order.append(current["title"])
        elif current is None:
            continue
        elif ":" in line:
            key, _, value = line.partition(":")
            key = key.strip()
            if key in keys:
                current[key] = value.strip()
    return order, cases


def weights_of(text):
    """The raw weight list -> [(name, int32 value)]."""
    out = []
    for name, value in re.findall(r"\('([^']+)', 'int32', (-?\d+)\)", text):
        out.append((name, int(value)))
    return out


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default=os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                         "results", "2026-12-06"))
    args = ap.parse_args()

    raw_path = os.path.join(args.results_dir, "text-weights-raw.txt")
    doc_path = os.path.join(args.results_dir, "text-weights.md")
    for path in (raw_path, doc_path):
        if not os.path.exists(path):
            print("MISSING %s" % path)
            return 1

    raw = open(raw_path).read()
    doc = open(doc_path).read()
    order, cases = parse_raw(raw_path)
    c = Checker()

    # -- the reference the record was measured against --
    c.check("the raw names the mongod version", "8.3.9" in raw, True)
    c.check("the raw names the feature compatibility version",
            "featureCompatibilityVersion 8.3" in raw, True)

    # -- the counts --
    verdicts = {}
    for case in cases.values():
        verdicts[case.get("verdict")] = verdicts.get(case.get("verdict"), 0) + 1
    c.check("cases measured", len(cases), CASES)
    c.check("agree", verdicts.get("agree", 0), AGREE)
    c.check("refuses-differ", verdicts.get("refuses-differ", 0), REFUSES_DIFFER)
    c.check("one-refuses", verdicts.get("one-refuses", 0), ONE_REFUSES)
    c.check("echo-differs", verdicts.get("echo-differs", 0), ECHO_DIFFERS)
    c.check("every case has a verdict",
            sum(1 for case in cases.values() if case.get("verdict") is None), 0)

    # -- the record quotes the counts --
    for number in (str(CASES), str(AGREE), str(REFUSES_DIFFER)):
        c.check("the record quotes %s" % number, number in doc, True)

    # -- the conversion of an accepted weight --
    for title, expected in CONVERSIONS.items():
        case = cases.get(title)
        if case is None:
            c.check("the case %r exists" % title, False, True)
            continue
        weights = dict(weights_of(case.get("mongo-weights", "")))
        c.check("mongod converts %s to %d" % (title, expected),
                weights.get("b"), expected)
        c.check("KryptonDB agrees on %s" % title, case.get("verdict"), "agree")

    # -- the range: the reported value is the CONVERTED one --
    for title, expected in RANGES.items():
        case = cases.get(title)
        if case is None:
            c.check("the case %r exists" % title, False, True)
            continue
        c.check("mongod reports the converted weight of %s" % title,
                ("but found: %d" % expected) in case.get("mongo", ""), True)
        c.check("KryptonDB reports the same weight of %s" % title,
                ("but found: %d" % expected) in case.get("kdb", ""), True)

    # -- the echo --
    for title, expected in ECHOES.items():
        case = cases.get(title)
        if case is None:
            c.check("the case %r exists" % title, False, True)
            continue
        c.check("mongod echoes %s" % title,
                weights_of(case.get("mongo-weights", "")), expected)
        c.check("KryptonDB echoes %s like mongod" % title,
                weights_of(case.get("kdb-weights", "")), expected)
        c.check("KryptonDB echoes mongod's index key of %s" % title,
                case.get("mongo-key"), case.get("kdb-key"))

    # -- the divergences the record still lists --
    for title in OPEN_ITEMS:
        case = cases.get(title)
        if case is None:
            c.check("the open case %r exists" % title, False, True)
            continue
        c.check("the open case %r does not agree" % title,
                case.get("verdict") != "agree", True)
    items = sorted(set(re.findall(r"^\| (O\d+) \|", doc, re.MULTILINE)))
    c.check("the record lists the open items O31 to O35", items,
            ["O31", "O32", "O33", "O34", "O35"])

    print("checks passed: %d" % c.passed)
    if c.failed:
        for line in c.failed:
            print("FAILED  %s" % line)
        return 1
    print("FAILED  0")
    return 0


if __name__ == "__main__":
    sys.exit(main())
