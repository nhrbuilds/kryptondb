#!/usr/bin/env python3
"""Check the geo strictness record against its own raw output.

The record (results/2026-12-13/geo-strictness.md) states mongod 9.0.9's
refusals for the geo operator documents -- their codes and their messages,
the paths they hold in, the way a number is rendered, and the refusals that
are measured but not implemented yet. This script re-derives every one of
those claims from the raw probe output.

Usage:
  check_geo_strictness.py [--results-dir scripts/perf-campaign/results/2026-12-13]
"""
from __future__ import annotations

import argparse
import os
import sys

# The numbers the record quotes, re-derived from the raw output below.
CASES = 24
AGREE = 24
ONE_REFUSES = 0
REFUSES_DIFFER = 0

# The outcomes the record quotes, case by case: the mongod answer and the
# KryptonDB answer.
EXPECTED = {
    "standalone_min_distance":
        ("err 2 unknown operator: $minDistance",
         "err 2 unknown operator: $minDistance"),
    "standalone_max_distance":
        ("err 2 unknown operator: $maxDistance",
         "err 2 unknown operator: $maxDistance"),
    "geo_within_sibling_max_distance":
        ("err 2 can't parse extra field: $maxDistance: 200000",
         "err 2 can't parse extra field: $maxDistance: 200000"),
    "geo_within_sibling_min_distance":
        ("err 2 can't parse extra field: $minDistance: 200000",
         "err 2 can't parse extra field: $minDistance: 200000"),
    "geo_intersects_sibling_max_distance":
        ("err 2 can't parse extra field: $maxDistance: 200000",
         "err 2 can't parse extra field: $maxDistance: 200000"),
    "misspelled_operand_option":
        ("err 2 invalid argument in geo near query: maxDistance",
         "err 2 invalid argument in geo near query: maxDistance"),
    "geo_shape_extra_field_find":
        ("err 2 can't parse extra field: $bogus: 1",
         "err 2 can't parse extra field: $bogus: 1"),
    # The two paths where mongod does not reach the shape at all: the
    # $elemMatch's own document and the $not's own document.
    "geo_shape_extra_field_elem_match": ("ok []", "ok []"),
    "geo_shape_extra_field_not":
        ("err 2 unknown operator: loc", "err 2 unknown operator: loc"),
    "geo_shape_extra_field_and":
        ("err 2 can't parse extra field: $bogus: 1",
         "err 2 can't parse extra field: $bogus: 1"),
    "geo_shape_extra_field_count":
        ("err 2 can't parse extra field: $bogus: 1",
         "err 2 can't parse extra field: $bogus: 1"),
    "geo_shape_extra_field_distinct":
        ("err 2 can't parse extra field: $bogus: 1",
         "err 2 can't parse extra field: $bogus: 1"),
    "geo_shape_extra_field_aggregate":
        ("err 2 can't parse extra field: $bogus: 1",
         "err 2 can't parse extra field: $bogus: 1"),
    "bound_rendered_as_int":
        ("err 2 geo near accepts just one argument when querying for a GeoJSON"
         " point. Extra field found: $maxDistance: 1000",
         "err 2 geo near accepts just one argument when querying for a GeoJSON"
         " point. Extra field found: $maxDistance: 1000"),
    "bound_rendered_as_double":
        ("err 2 geo near accepts just one argument when querying for a GeoJSON"
         " point. Extra field found: $maxDistance: 1.0",
         "err 2 geo near accepts just one argument when querying for a GeoJSON"
         " point. Extra field found: $maxDistance: 1.0"),
    "bound_rendered_as_exponent":
        ("err 2 geo near accepts just one argument when querying for a GeoJSON"
         " point. Extra field found: $maxDistance: 1e+20",
         "err 2 geo near accepts just one argument when querying for a GeoJSON"
         " point. Extra field found: $maxDistance: 1e+20"),
    "operand_an_empty_document":
        ("err 2 invalid point provided to geo near query: {}",
         "err 2 invalid point provided to geo near query: {}"),
    "operand_a_document_of_foo":
        ("err 2 invalid point provided to geo near query: { foo: 1 }",
         "err 2 invalid point provided to geo near query: { foo: 1 }"),
    # -- the open items: measured, not implemented --
    "operand_a_number":
        ("err 2 near must be first in: { $near: 5 }",
         "err 2 near must be first in: { $near: 5 }"),
    "operand_a_one_element_array":
        ("err 2 invalid point provided to geo near query: { 0: 1.0 }",
         "err 2 invalid point provided to geo near query: { 0: 1.0 }"),
    "operand_a_three_element_array":
        ("ok [2, 1]",
         "ok [2, 1]"),
    "near_in_an_aggregation_match":
        ("err 5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details.",
         "err 5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details."),
    "natural_sort_with_near":
        ("err 2 geoNear expression not allowed with $natural sort order",
         "err 2 geoNear expression not allowed with $natural sort order"),
    "natural_sort_with_near_sphere":
        ("err 2 geoNear expression not allowed with $natural sort order",
         "err 2 geoNear expression not allowed with $natural sort order"),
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
    for line in open(path):
        line = line.rstrip(chr(10))
        if line.startswith("=== CASE "):
            current = {"title": line[len("=== CASE "):]}
            cases[current["title"]] = current
            order.append(current["title"])
        elif current is None:
            continue
        elif ": " in line:
            key, value = line.strip().split(": ", 1)
            current[key.strip()] = value
    return order, cases


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default="scripts/perf-campaign/results/2026-12-13")
    args = ap.parse_args()
    raw = os.path.join(args.results_dir, "geo-strictness-raw.txt")
    if not os.path.exists(raw):
        print("missing raw output: %s" % raw)
        return 1
    order, cases = parse_raw(raw)
    checker = Checker()

    checker.check("case count", len(order), CASES)
    verdicts = {}
    for title in order:
        verdicts[cases[title]["verdict"]] = verdicts.get(cases[title]["verdict"], 0) + 1
    checker.check("agree count", verdicts.get("agree", 0), AGREE)
    checker.check("one-refuses count", verdicts.get("one-refuses", 0), ONE_REFUSES)
    checker.check("refuses-differ count", verdicts.get("refuses-differ", 0), REFUSES_DIFFER)
    checker.check("no other verdict",
                  sorted(v for v in verdicts if v not in
                         ("agree", "one-refuses", "refuses-differ")), [])

    for title, (mongo, kdb) in EXPECTED.items():
        if title not in cases:
            checker.check("%s present" % title, False, True)
            continue
        checker.check("%s mongod" % title, cases[title]["mongod"], mongo)
        checker.check("%s kryptondb" % title, cases[title]["kryptondb"], kdb)
        expected_verdict = ("agree" if mongo == kdb
                            else ("one-refuses"
                                  if not mongo.startswith("err")
                                  or not kdb.startswith("err")
                                  else "refuses-differ"))
        checker.check("%s verdict" % title, cases[title]["verdict"], expected_verdict)

    print("checks: %d passed, %d failed" % (checker.passed, len(checker.failed)))
    for failure in checker.failed:
        print("  FAIL %s" % failure)
    return 1 if checker.failed else 0


if __name__ == "__main__":
    sys.exit(main())
