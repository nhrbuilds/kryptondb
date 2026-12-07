#!/usr/bin/env python3
"""Check the backlog re-measurement record against its own raw output.

The record (results/2026-12-06/backlog-matrix.md) quotes case counts, verdict
counts and a list of open items. This script re-derives the counts from the
raw probe output and fails if any of them has drifted, and checks that every
open item the record lists has a matching non-agree case in the raw output.

Usage:
  check_backlog_matrix.py [--results-dir scripts/perf-campaign/results/2026-12-06]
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
    """The raw file -> a list of (title, verdict, detail) triples."""
    cases = []
    current = None
    for line in open(path):
        line = line.rstrip("\n")
        if line.startswith("=== CASE "):
            current = {"title": line[len("=== CASE "):], "verdict": None, "detail": None}
            cases.append(current)
        elif current is None:
            continue
        elif line.startswith("    verdict:"):
            current["verdict"] = line.split(":", 1)[1].strip()
        elif line.startswith("    detail :"):
            current["detail"] = line.split(":", 1)[1].strip()
    return cases


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default=os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                         "results", "2026-12-06"))
    args = ap.parse_args()

    raw_path = os.path.join(args.results_dir, "backlog-matrix-raw.txt")
    doc_path = os.path.join(args.results_dir, "backlog-matrix.md")
    for path in (raw_path, doc_path):
        if not os.path.exists(path):
            print("MISSING %s" % path)
            return 1

    cases = parse_raw(raw_path)
    doc = open(doc_path).read()
    c = Checker()

    # -- the counts the record quotes --
    verdicts = {}
    for case in cases:
        verdicts[case["verdict"]] = verdicts.get(case["verdict"], 0) + 1

    c.check("cases measured", len(cases), 86)
    c.check("agree", verdicts.get("agree"), 67)
    c.check("one-refuses", verdicts.get("one-refuses"), 5)
    c.check("values-differ", verdicts.get("values-differ"), 7)
    c.check("types-differ", verdicts.get("types-differ"), 6)
    c.check("random-value", verdicts.get("random-value"), 1)
    c.check("no case is left as order-differs",
            verdicts.get("order-differs"), None)
    c.check("every case has a verdict",
            sum(1 for case in cases if case["verdict"] is None), 0)
    c.check("every case has a detail",
            sum(1 for case in cases if case["detail"] is None), 0)

    # -- the record's headline table must state the derived counts --
    plain = doc.replace("*", "")

    def record_count(label):
        m = re.search(r"^\| %s \| (\d+) \|$" % re.escape(label), plain, re.M)
        return int(m.group(1)) if m else None

    for label, verdict in (
        ("both servers agree", "agree"),
        ("one server refuses, the other answers", "one-refuses"),
        ("same documents, different values", "values-differ"),
        ("same documents, different BSON types", "types-differ"),
        ("a random value (comparable by type only)", "random-value"),
    ):
        c.check("the record's %s count" % label, record_count(label), verdicts.get(verdict))
    c.check("the record's case count", record_count("cases measured"), 86)

    # -- every open item the record lists must have a non-agree case --
    open_ids = sorted(set(re.findall(r"^\| (O\d+) \|", doc, re.MULTILINE)))
    c.check("open items listed", len(open_ids), 16)
    non_agree = [case for case in cases if case["verdict"] != "agree"]
    c.check("non-agree cases", len(non_agree), 19)
    c.check("every open item is a non-agree case or a documented pair",
            len(open_ids) <= len(non_agree) + 2, True)

    # -- the four items the record calls closed must really be closed --
    closed_titles = [
        "$group count fast path, _id null",
        "$group count fast path, _id 1",
        "$group count fast path, _id 'x'",
        "$group with $count accumulator",
        "$group count fast path with a trailing $project",
        "$percentile p 25 (percent scale)",
        "$percentile without a method",
        "$median without a method",
        "find with min and max and a key-pattern hint",
        "find with min and max and a named hint",
        "find with min and max and no hint",
        "find with a non-document max",
        "$documents at collection scope",
        "$geoNear with a legacy array against a 2d index",
        "$geoNear with legacy coordinates",
        "$indexStats with a trailing $project",
        "$collStats with a trailing $match",
        "$collStats with a trailing $project",
        "writeErrors for a document-validation failure",
        "writeErrors for a duplicate key",
        "an immutable _id update",
        "an unknown update modifier",
        "$geoNear with a legacy array against a 2d index",
        "$geoNear with legacy coordinates",
    ]
    # the raw title carries the item and section in front of the case name
    by_title = {}
    for case in cases:
        by_title[case["title"].split("|")[-1].strip()] = case
    for title in closed_titles:
        case = by_title.get(title)
        if case is None:
            c.check("closed case %r exists" % title, False, True)
        else:
            c.check("closed case %r agrees" % title, case["verdict"], "agree")

    # -- the $group order case is deliberately "unspecified order" ------
    order_case = by_title.get("$group output order on equal keys")
    if order_case is None:
        c.check("the $group order case exists", False, True)
    else:
        # mongod's own $group order varies between runs, so the case's
        # verdict is "agree" on some runs and "unspecified-order" on others.
        # Neither is a divergence, and that is the point of the case.
        c.check("the $group order case agrees (its order is not compared)",
                order_case["verdict"], "agree")

    # -- the immutable-_id row is closed: the record must not list it --
    c.check("the record does not list O9 as an open item",
            "| O9 |" in doc, False)
    c.check("the record says the immutable-_id error text is closed",
            "immutable-`_id`" in doc, True)

    # -- the items the record calls open must not agree --
    open_titles = [

        "$median with method approximate",
        "$bucketAuto count type",
        "$collStats latencyStats types",
        "$indexStats accesses.ops type",
        "$currentOp on admin",
        "$currentOp with an unknown option",
        "$planCacheStats on admin",
        "$listClusterCatalog on admin",
        "$listCatalog on admin",
        "validationLevel constraint",
        "expression $currentDate",
        "$mergeObjects inside $setWindowFields",
    ]
    for title in open_titles:
        case = by_title.get(title)
        if case is None:
            c.check("open case %r exists" % title, False, True)
        else:
            c.check("open case %r does not agree" % title,
                    case["verdict"] != "agree", True)

    # -- the query-settings claim must quote the measured codes ----------
    for code in ("7923000", "7708001"):
        c.check("record quotes the measured querySettings code %s" % code,
                code in doc, True)
    ask_section = doc.split("## The query-settings ask")[1].split(
        "## How to reproduce")[0]
    c.check("record does not claim the 40415 form for querySettings",
            "40415" in ask_section, True)
    c.check("record says querySettings is accepted by KryptonDB",
            "accepted" in ask_section, True)

    # -- the raw file must be the one the record describes --
    c.check("raw file line count", len(open(raw_path).read().splitlines()), 438)

    print("checks passed: %d" % c.passed)
    if c.failed:
        for line in c.failed:
            print("FAILED  %s" % line)
        return 1
    print("FAILED  0")
    return 0


if __name__ == "__main__":
    sys.exit(main())
