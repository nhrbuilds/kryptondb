#!/usr/bin/env python3
"""Check the `$near` open-items record against its own raw output.

The record (results/2026-12-13/geo-near-open.md) states mongod 9.0.9's
answers for the `$near` operand's own shape, the unknown sibling beside
`$near`, the `$natural` sort order and the `$near` inside an aggregation
`$match` -- each with its code, its codeName and its message, and what
KryptonDB answers for it. This script re-derives every one of those claims
from the raw probe output.

Usage:
  check_geo_near_open.py [--results-dir scripts/perf-campaign/results/2026-12-13]
"""
from __future__ import annotations

import argparse
import os
import sys

# The numbers the record quotes, re-derived from the raw output below.
CASES = 54
AGREE = 54
ONE_REFUSES = 0
REFUSES_DIFFER = 0

# The outcomes the record quotes, case by case: the mongod answer and the
# KryptonDB answer.
EXPECTED = {
    "operand_a_number":
        ("err 2 BadValue near must be first in: { $near: 5 }",
         "err 2 BadValue near must be first in: { $near: 5 }"),
    "operand_a_number_near_sphere":
        ("err 2 BadValue near must be first in: { $nearSphere: 5 }",
         "err 2 BadValue near must be first in: { $nearSphere: 5 }"),
    "operand_a_string":
        ("err 2 BadValue near must be first in: { $near: \"abc\" }",
         "err 2 BadValue near must be first in: { $near: \"abc\" }"),
    "operand_a_null":
        ("err 2 BadValue near must be first in: { $near: null }",
         "err 2 BadValue near must be first in: { $near: null }"),
    "operand_a_bool":
        ("err 2 BadValue near must be first in: { $near: true }",
         "err 2 BadValue near must be first in: { $near: true }"),
    "operand_an_empty_array":
        ("err 2 BadValue invalid point provided to geo near query: {}",
         "err 2 BadValue invalid point provided to geo near query: {}"),
    "operand_a_one_element_array":
        ("err 2 BadValue invalid point provided to geo near query: { 0: 1.0 }",
         "err 2 BadValue invalid point provided to geo near query: { 0: 1.0 }"),
    "operand_a_two_element_array":
        ("ok [2, 1]",
         "ok [2, 1]"),
    "operand_a_three_element_array":
        ("ok [2, 1]",
         "ok [2, 1]"),
    "operand_a_four_element_array":
        ("err 2 BadValue invalid point provided to geo near query: { 0: 1.0, 1: 2.0, 2: 3.0, 3: 4.0 }",
         "err 2 BadValue invalid point provided to geo near query: { 0: 1.0, 1: 2.0, 2: 3.0, 3: 4.0 }"),
    "operand_an_array_of_strings":
        ("err 2 BadValue invalid point provided to geo near query: { 0: \"a\", 1: \"b\" }",
         "err 2 BadValue invalid point provided to geo near query: { 0: \"a\", 1: \"b\" }"),
    "operand_a_third_element_string":
        ("err 2 BadValue invalid point provided to geo near query: { 0: 1.0, 1: 2.0, 2: \"x\" }",
         "err 2 BadValue invalid point provided to geo near query: { 0: 1.0, 1: 2.0, 2: \"x\" }"),
    "operand_a_bare_polygon":
        ("err 2 BadValue invalid point provided to geo near query: { type: \"Polygon\", coordinates: [ [ [ -1, -1 ], [ -1, 1 ], [ 1, 1 ], [ 1, -1 ], [ -1, -1 ] ] ] }",
         "err 2 BadValue invalid point provided to geo near query: { type: \"Polygon\", coordinates: [ [ [ -1, -1 ], [ -1, 1 ], [ 1, 1 ], [ 1, -1 ], [ -1, -1 ] ] ] }"),
    "operand_a_bare_point":
        ("ok [1, 2]",
         "ok [1, 2]"),
    "operand_a_bare_document_of_foo":
        ("err 2 BadValue invalid point provided to geo near query: { foo: 1 }",
         "err 2 BadValue invalid point provided to geo near query: { foo: 1 }"),
    "operand_a_bare_point_without_coordinates":
        ("err 2 BadValue invalid point provided to geo near query: { type: \"Point\" }",
         "err 2 BadValue invalid point provided to geo near query: { type: \"Point\" }"),
    "operand_a_bare_document_with_coordinates_only":
        ("ok [1, 2]",
         "ok [1, 2]"),
    "operand_a_geometry_polygon":
        ("err 2 BadValue invalid point in geo near query $geometry argument: { type: \"Polygon\", coordinates: [ [ [ -1, -1 ], [ -1, 1 ], [ 1, 1 ], [ 1, -1 ], [ -1, -1 ] ] ] }  Expected geojson geometry with type Point, but got type Polygon",
         "err 2 BadValue invalid point in geo near query $geometry argument: { type: \"Polygon\", coordinates: [ [ [ -1, -1 ], [ -1, 1 ], [ 1, 1 ], [ 1, -1 ], [ -1, -1 ] ] ] }  Expected geojson geometry with type Point, but got type Polygon"),
    "operand_a_geometry_line_string":
        ("err 2 BadValue invalid point in geo near query $geometry argument: { type: \"LineString\", coordinates: [ [ 0.0, 0.0 ], [ 1.0, 1.0 ] ] }  Expected geojson geometry with type Point, but got type LineString",
         "err 2 BadValue invalid point in geo near query $geometry argument: { type: \"LineString\", coordinates: [ [ 0.0, 0.0 ], [ 1.0, 1.0 ] ] }  Expected geojson geometry with type Point, but got type LineString"),
    "operand_a_geometry_number":
        ("err 2 BadValue $geometry is required for geo near query",
         "err 2 BadValue $geometry is required for geo near query"),
    "operand_a_geometry_empty_document":
        ("err 2 BadValue invalid point in geo near query $geometry argument: {}  Point must be an array or object, instead got type missing",
         "err 2 BadValue invalid point in geo near query $geometry argument: {}  Point must be an array or object, instead got type missing"),
    "operand_a_geometry_with_coordinates_only":
        ("ok [1, 2]",
         "ok [1, 2]"),
    "operand_a_geometry_polygon_and_a_misspelled_key":
        ("err 2 BadValue invalid point in geo near query $geometry argument: { type: \"Polygon\", coordinates: [ [ [ -1, -1 ], [ -1, 1 ], [ 1, 1 ], [ 1, -1 ], [ -1, -1 ] ] ] }  Expected geojson geometry with type Point, but got type Polygon",
         "err 2 BadValue invalid point in geo near query $geometry argument: { type: \"Polygon\", coordinates: [ [ [ -1, -1 ], [ -1, 1 ], [ 1, 1 ], [ 1, -1 ], [ -1, -1 ] ] ] }  Expected geojson geometry with type Point, but got type Polygon"),
    "operand_a_geometry_point_with_an_extra_key":
        ("err 2 BadValue invalid argument in geo near query: foo",
         "err 2 BadValue invalid argument in geo near query: foo"),
    "operand_a_geometry_point_with_four_coordinates":
        ("ok [1, 2]",
         "ok [1, 2]"),
    "near_unknown_sibling_find":
        ("err 34413 Location34413 invalid argument in geo near query: zzUnknown",
         "err 34413 Location34413 invalid argument in geo near query: zzUnknown"),
    "near_unknown_sibling_count":
        ("err 34413 Location34413 invalid argument in geo near query: zzUnknown",
         "err 34413 Location34413 invalid argument in geo near query: zzUnknown"),
    "near_unknown_sibling_distinct":
        ("err 34413 Location34413 invalid argument in geo near query: zzUnknown",
         "err 34413 Location34413 invalid argument in geo near query: zzUnknown"),
    "near_unknown_sibling_aggregate":
        ("err 5626500 Location5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details.",
         "err 5626500 Location5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details."),
    "near_unknown_sibling_elem_match":
        ("err 34413 Location34413 invalid argument in geo near query: zzUnknown",
         "err 34413 Location34413 invalid argument in geo near query: zzUnknown"),
    "near_unknown_sibling_and":
        ("err 34413 Location34413 invalid argument in geo near query: zzUnknown",
         "err 34413 Location34413 invalid argument in geo near query: zzUnknown"),
    "near_sphere_unknown_sibling_find":
        ("err 34413 Location34413 invalid argument in geo near query: zzUnknown",
         "err 34413 Location34413 invalid argument in geo near query: zzUnknown"),
    "natural_sort_with_near":
        ("err 2 BadValue geoNear expression not allowed with $natural sort order",
         "err 2 BadValue geoNear expression not allowed with $natural sort order"),
    "natural_sort_descending_with_near":
        ("err 2 BadValue geoNear expression not allowed with $natural sort order",
         "err 2 BadValue geoNear expression not allowed with $natural sort order"),
    "natural_sort_with_near_sphere":
        ("err 2 BadValue geoNear expression not allowed with $natural sort order",
         "err 2 BadValue geoNear expression not allowed with $natural sort order"),
    "natural_sort_with_near_and_a_limit":
        ("err 2 BadValue geoNear expression not allowed with $natural sort order",
         "err 2 BadValue geoNear expression not allowed with $natural sort order"),
    "natural_sort_without_near":
        ("ok [1]",
         "ok [1]"),
    "natural_sort_with_near_in_an_and":
        ("err 2 BadValue geoNear expression not allowed with $natural sort order",
         "err 2 BadValue geoNear expression not allowed with $natural sort order"),
    "natural_sort_with_an_elem_match":
        ("err 2 BadValue geoNear expression not allowed with $natural sort order",
         "err 2 BadValue geoNear expression not allowed with $natural sort order"),
    "natural_sort_with_a_nested_field":
        ("ok []",
         "ok []"),
    "natural_sort_with_near_without_a_geo_index":
        ("err 2 BadValue geoNear expression not allowed with $natural sort order",
         "err 2 BadValue geoNear expression not allowed with $natural sort order"),
    "find_and_modify_with_a_natural_sort":
        ("err 2 BadValue geoNear expression not allowed with $natural sort order",
         "err 2 BadValue geoNear expression not allowed with $natural sort order"),
    "match_with_a_nested_field":
        ("ok []",
         "ok []"),
    "near_in_an_aggregation_match":
        ("err 5626500 Location5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details.",
         "err 5626500 Location5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details."),
    "near_sphere_in_an_aggregation_match":
        ("err 5626500 Location5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details.",
         "err 5626500 Location5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details."),
    "near_in_an_aggregation_match_after_a_stage":
        ("err 5626500 Location5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details.",
         "err 5626500 Location5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details."),
    "near_in_an_and_match":
        ("err 5626500 Location5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details.",
         "err 5626500 Location5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details."),
    "geo_near_in_an_aggregation_match":
        ("err 5626500 Location5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details.",
         "err 5626500 Location5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details."),
    "near_in_a_facet_match":
        ("err 5626500 Location5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details.",
         "err 5626500 Location5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details."),
    "near_in_a_lookup_pipeline":
        ("err 5626500 Location5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details.",
         "err 5626500 Location5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details."),
    "near_in_a_union_with_pipeline":
        ("err 5626500 Location5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details.",
         "err 5626500 Location5626500 $geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details."),
    "geo_within_in_an_aggregation_match":
        ("ok [1, 2]",
         "ok [1, 2]"),
    "count_with_a_near_query":
        ("ok {'n': 2, 'ok': 1.0}",
         "ok {'n': 2, 'ok': 1.0}"),
    "distinct_with_a_near_query":
        ("ok {'values': [0.0, 1.0], 'ok': 1.0}",
         "ok {'values': [0.0, 1.0], 'ok': 1.0}"),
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
    raw = os.path.join(args.results_dir, "geo-near-open-raw.txt")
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
