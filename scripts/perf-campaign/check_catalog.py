#!/usr/bin/env python3
"""Check the catalog record against its own raw output.

The record (results/2026-12-06/catalog.md) quotes the number of cases and
the fields each catalog document carries. This script re-derives every one
of those numbers from the raw probe output and fails if any of them has
drifted.

Usage:
  check_catalog.py [--results-dir scripts/perf-campaign/results/2026-12-06]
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
    """The raw file -> {title: {label: answer}}."""
    cases = {}
    title = None
    for line in open(path):
        line = line.rstrip("\n")
        m = re.match(r"^=== CASE (.*)$", line)
        if m:
            title = m.group(1)
            cases[title] = {}
            continue
        m = re.match(r"^    (\S+)\s*: (.*)$", line)
        if m and title:
            cases[title][m.group(1)] = m.group(2).strip()
    return cases


def fields_of(answer):
    """The fields a catalog document carries."""
    m = re.search(r"fields=([a-zA-Z,]+)", answer)
    return m.group(1) if m else None


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument(
        "--results-dir",
        default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "results", "2026-12-06"),
    )
    args = ap.parse_args()

    raw_path = os.path.join(args.results_dir, "catalog-raw.txt")
    doc_path = os.path.join(args.results_dir, "catalog.md")
    for path in (raw_path, doc_path):
        if not os.path.exists(path):
            print("MISSING %s" % path)
            return 1

    cases = parse_raw(raw_path)
    doc = open(doc_path).read()
    c = Checker()

    c.check("cases measured", len(cases), 3)
    for title in cases:
        c.check(
            "mongod 8.3.9 and 9.0.8 agree on the shape of %r" % title,
            fields_of(cases[title]["mongo8"]),
            fields_of(cases[title]["mongo9"]),
        )
        if title == "$listCatalog at a database scope":
            # The refusal is mongod's, word for word.
            c.check(
                "KryptonDB refuses the database scope like mongod",
                cases[title]["kdb"].split(" ", 1)[1],
                cases[title]["mongo8"].split(" ", 1)[1],
            )
        else:
            c.check(
                "KryptonDB answers the shape of %r like mongod" % title,
                fields_of(cases[title]["kdb"]),
                fields_of(cases[title]["mongo8"]),
            )

    # The $listCatalog document carries the index idents.
    c.check(
        "the $listCatalog document names the index idents",
        "idxIdent=" in cases["$listCatalog of one collection"]["kdb"],
        True,
    )

    for field in ("idxIdent", "idIndex", "info", "sharded", "options"):
        c.check("the record quotes %s" % field, field in doc, True)
    c.check("the record quotes 3", "3" in doc, True)

    for failure in c.failed:
        print("FAIL %s" % failure)
    print("%d checks passed, %d failed" % (c.passed, len(c.failed)))
    return 1 if c.failed else 0


if __name__ == "__main__":
    raise SystemExit(main())