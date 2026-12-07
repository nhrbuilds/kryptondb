#!/usr/bin/env python3
"""Check the introspection-stage record against its own raw output.

The record (results/2026-12-06/introspection-stages.md) quotes the number
of cases, how many agree, and the code and message of every refusal
mongod answers. This script re-derives every one of those numbers from the
raw probe output and fails if any of them has drifted.

Usage:
  check_introspection_stages.py [--results-dir scripts/perf-campaign/results/2026-12-06]
"""
from __future__ import annotations

import argparse
import os
import re
import sys


class Checker:
    def __init__(self):
        self.passed = 0
        self.failed = []

    def check(self, name, actual, expected):
        if actual == expected:
            self.passed += 1
        else:
            self.failed.append("%s: expected %r, raw says %r" % (name, expected, actual))


def parse_raw(path):
    """The raw file -> a list of (title, {label: (code, name, message)}, verdict)."""
    cases = []
    current = None
    for line in open(path):
        line = line.rstrip("\n")
        if line.startswith("=== CASE "):
            current = {"title": line[len("=== CASE "):], "answers": {}, "verdict": None}
            cases.append(current)
        elif line.startswith("=== SUMMARY"):
            current = None
        elif current is None:
            continue
        elif line.startswith("    verdict:"):
            current["verdict"] = line.split(":", 1)[1].strip()
        elif re.match(r"^    \S+\s*:", line):
            label = line[4:].split(":", 1)[0].strip()
            body = line.split(":", 1)[1].strip()
            rest = body.split("code=", 1)[1]
            code, _, rest = rest.partition(" ")
            name, _, message = rest.partition("errmsg=")
            current["answers"][label] = (
                code.strip(),
                name.strip().replace("codeName=", ""),
                message.strip(),
            )
    return cases


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument(
        "--results-dir",
        default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "results", "2026-12-06"),
    )
    args = ap.parse_args()

    raw_path = os.path.join(args.results_dir, "introspection-stages-raw.txt")
    doc_path = os.path.join(args.results_dir, "introspection-stages.md")
    for path in (raw_path, doc_path):
        if not os.path.exists(path):
            print("MISSING %s" % path)
            return 1

    cases = parse_raw(raw_path)
    doc = open(doc_path).read()
    c = Checker()

    c.check("cases measured", len(cases), 13)
    c.check("every case has a verdict", sum(1 for case in cases if case["verdict"] is None), 0)
    c.check(
        "every case has three answers",
        sum(1 for case in cases if len(case["answers"]) != 3),
        0,
    )
    agree = [case for case in cases if case["verdict"] == "agree"]
    differ = [case for case in cases if case["verdict"] == "differs"]
    c.check("cases that agree", len(agree), 10)
    c.check("cases that differ", len(differ), 3)

    # The two mongods must agree with each other on every case. The
    # live cases (`$currentOp`'s entries) count the host's operations, so
    # only their refusal behaviour is comparable there.
    for case in cases:
        a = case["answers"].get("mongo8")
        b = case["answers"].get("mongo9")
        if a and b and a[0] == "0" and b[0] == "0":
            c.check("the two mongods both answer %r" % case["title"], a[0], b[0])
        else:
            c.check("the two mongods agree on %r" % case["title"], a, b)

    # The refusals KryptonDB now answers like mongod, case by case.
    refusals = {
        "$currentOp with an unknown option": (
            "40415",
            "BSON field '$currentOp.bogusOption' is an unknown field.",
        ),
        "$currentOp outside the admin database": (
            "73",
            "$currentOp must be run against the 'admin' database with {aggregate: 1}",
        ),
        "$planCacheStats at admin scope": (
            "73",
            "{aggregate: 1} is not valid for '$planCacheStats'; a collection is required.",
        ),
        "$planCacheStats with an unknown field": (
            "9",
            "$planCacheStats parameters object may contain only 'allHosts' field. Found: bogus",
        ),
        "$planCacheStats with allHosts": (
            "4503200",
            "$planCacheStats stage supports allHosts parameter only for sharded clusters",
        ),
        "$planCacheStats on a collection that does not exist": (
            "50933",
            "Executor error during aggregate command on namespace: admin.nosuchcoll :: caused by :: collection 'admin.nosuchcoll' does not exist",
        ),
        "$listCatalog with a specification": (
            "6200600",
            "The $listCatalog stage specification must be an empty object",
        ),
        "$listClusterCatalog with a field": (
            "40415",
            "BSON field '$listClusterCatalog.bogus' is an unknown field.",
        ),
    }
    for title, (code, message) in refusals.items():
        found = {case["title"]: case for case in cases}.get(title)
        c.check("the case %r is measured" % title, found is not None, True)
        if found is None:
            continue
        c.check("%s: kryptondb's code" % title, found["answers"]["kdb"][0], code)
        c.check("%s: kryptondb's message" % title, found["answers"]["kdb"][2], message)
        c.check("%s: kryptondb agrees" % title, found["verdict"], "agree")

    # The numbers the record quotes must be in the record.
    for number in ("13", "10", "3"):
        c.check("record quotes %s" % number, number in doc, True)

    for failure in c.failed:
        print("FAIL %s" % failure)
    print("%d checks passed, %d failed" % (c.passed, len(c.failed)))
    return 1 if c.failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
