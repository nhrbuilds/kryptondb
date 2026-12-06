#!/usr/bin/env python3
"""Check the `bucketSize` record against its own raw output.

The record (results/2026-12-06/bucket-size.md) states mongod 8.3.9's
contract for the `bucketSize` index option: which values it accepts, how it
echoes them, which values it refuses and with which code and message, and
that the option does not change the time-series bucketing. This script
re-derives every one of those claims from the raw probe output.

Usage:
  check_bucket_size.py [--results-dir scripts/perf-campaign/results/2026-12-06]
"""
from __future__ import annotations

import argparse
import os
import re
import sys

# The numbers the record quotes, re-derived from the raw output below.
CASES = 27
AGREE = 23

# An accepted bucket size, and the double mongod echoes it as.
ACCEPTED = {
    "accepted_int32": 100.0,
    "accepted_int64": 7.0,
    "accepted_double": 2.5,
    "accepted_decimal": 2.5,
    "accepted_zero": 0.0,
    "accepted_negative": -1.0,
    "accepted_huge": 1099511627776.0,
    "time_series_index": 60.0,
}

# A bucket size mongod refuses, and the type name it names.
REFUSED = {
    "refused_string": "string",
    "refused_null": "null",
    "refused_bool": "bool",
    "refused_array": "array",
    "refused_object": "object",
    "refused_date": "date",
    "refused_objectid": "objectId",
    "refused_timestamp": "timestamp",
    "refused_regex": "regex",
    "refused_code": "javascript",
    "refused_binData": "binData",
    "refused_minKey": "minKey",
    "refused_maxKey": "maxKey",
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
    """The raw file -> (order, cases)."""
    cases = {}
    order = []
    current = None
    keys = ("verdict", "spec", "mongo", "kdb", "mongo-bucketSize",
            "kdb-bucketSize", "plain", "bucket")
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


def echoed(text):
    """The raw echo -> (type, value) or None."""
    m = re.search(r"\('([^']+)', (-?[0-9.eE+-]+)\)", text)
    if not m:
        return None
    return (m.group(1), float(m.group(2)))


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default=os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                         "results", "2026-12-06"))
    args = ap.parse_args()

    raw_path = os.path.join(args.results_dir, "bucket-size-raw.txt")
    doc_path = os.path.join(args.results_dir, "bucket-size.md")
    for path in (raw_path, doc_path):
        if not os.path.exists(path):
            print("MISSING %s" % path)
            return 1

    raw = open(raw_path).read()
    doc = open(doc_path).read()
    order, cases = parse_raw(raw_path)
    c = Checker()

    # -- the reference --
    c.check("the raw names the mongod version", "8.3.9" in raw, True)
    c.check("the raw names the feature compatibility version",
            "featureCompatibilityVersion 8.3" in raw, True)

    # -- the counts --
    verdicts = {}
    for case in cases.values():
        verdicts[case.get("verdict")] = verdicts.get(case.get("verdict"), 0) + 1
    c.check("cases measured", len(cases), CASES)
    c.check("agree", verdicts.get("agree", 0), AGREE)
    c.check("one-refuses", verdicts.get("one-refuses", 0), 0)
    # The binary case differs only in how the echoed spec prints the value
    # (O32 of the text-weights record), and three cases differ in the ORDER
    # of the refusals (O36 and O37 of the text-weights record).
    c.check("refuses-differ", verdicts.get("refuses-differ", 0), 4)
    c.check("echo-differs", verdicts.get("echo-differs", 0), 0)
    c.check("every case has a verdict",
            sum(1 for case in cases.values() if case.get("verdict") is None), 0)

    # -- the record quotes the counts --
    for number in (str(CASES), str(AGREE)):
        c.check("the record quotes %s" % number, number in doc, True)

    # -- an accepted bucket size is echoed as a double --
    for title, expected in ACCEPTED.items():
        case = cases.get(title)
        if case is None:
            c.check("the case %r exists" % title, False, True)
            continue
        mongo = echoed(case.get("mongo-bucketSize", ""))
        c.check("mongod echoes %s as a double" % title,
                mongo is not None and mongo[0] == "double", True)
        c.check("mongod echoes %s as %r" % (title, expected),
                mongo is not None and mongo[1] == expected, True)
        c.check("KryptonDB echoes %s like mongod" % title,
                case.get("kdb-bucketSize"), case.get("mongo-bucketSize"))

    # -- a refused bucket size --
    for title, type_name in REFUSED.items():
        case = cases.get(title)
        if case is None:
            c.check("the case %r exists" % title, False, True)
            continue
        phrase = "The field 'bucketSize' must be a number, but got %s" % type_name
        c.check("mongod refuses %s with code 14" % title,
                "code=14" in case.get("mongo", ""), True)
        c.check("mongod names the type of %s" % title,
                phrase in case.get("mongo", ""), True)
        c.check("KryptonDB refuses %s with code 14" % title,
                "code=14" in case.get("kdb", ""), True)
        c.check("KryptonDB names the type of %s" % title,
                phrase in case.get("kdb", ""), True)
        if title == "refused_binData":
            # The only difference is how the echoed specification prints a
            # binary value (O32 of the text-weights record).
            c.check("the binary case is the known rendering difference",
                    case.get("verdict"), "refuses-differ")
        else:
            c.check("KryptonDB refuses %s like mongod" % title,
                    case.get("kdb"), case.get("mongo"))

    # -- the order of the refusals --
    ORDER = {
        "order_no_key": ("14", "9"),
        "order_no_name": ("14", "9"),
        "order_v3": ("67", "14"),
    }
    for title, (mongo_code, kdb_code) in ORDER.items():
        case = cases.get(title)
        if case is None:
            c.check("the case %r exists" % title, False, True)
            continue
        c.check("mongod answers %s with %s" % (title, mongo_code),
                ("code=%s " % mongo_code) in case.get("mongo", ""), True)
        c.check("KryptonDB answers %s with %s" % (title, kdb_code),
                ("code=%s " % kdb_code) in case.get("kdb", ""), True)
    unknown = cases.get("order_unknown_field")
    if unknown is None:
        c.check("the unknown field case exists", False, True)
    else:
        c.check("an unknown field still wins over the bucket size type",
                unknown.get("verdict"), "agree")

    # -- the option does not change the bucketing --
    buckets = cases.get("the_buckets_are_identical")
    if buckets is None:
        c.check("the bucket comparison exists", False, True)
    else:
        c.check("the buckets are identical with and without the option",
                buckets.get("verdict"), "agree")
        c.check("the bucket spans are the same",
                buckets.get("plain"), buckets.get("bucket"))

    print("checks passed: %d" % c.passed)
    if c.failed:
        for line in c.failed:
            print("FAILED  %s" % line)
        return 1
    print("FAILED  0")
    return 0


if __name__ == "__main__":
    sys.exit(main())
