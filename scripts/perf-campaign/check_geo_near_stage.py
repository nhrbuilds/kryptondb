#!/usr/bin/env python3
"""Check the `$geoNear` stage record against its own raw output.

The record (results/2026-12-13/geo-near-stage.md) states mongod 9.0.9's
answers for the `$geoNear` stage: which operand rides which index, what the
distance measures, the order of the equidistant documents, and the shape of
the stage's own options. This script re-derives every one of those claims
from the raw probe output.

The expected answers below are the measured ones, taken from the reference
server's run -- so the checker fails if the raw output ever drifts from the
record.

Usage:
  check_geo_near_stage.py [--results-dir scripts/perf-campaign/results/2026-12-13]
"""
from __future__ import annotations

import argparse
import ast
import os
import sys

# The numbers the record quotes.
CASES = 37
AGREE = 23
ORDER_DIFFERS = 14
ONE_REFUSES = 0
REFUSES_DIFFER = 0
ANSWER_DIFFERS = 0

# The outcomes the record quotes, case by case: the mongod answer and the
# KryptonDB answer.
# mongod 9.0.9 wraps a code-291 answer in its planner's own frame:
#   error enumerating plans for query: ns=<ns>Tree: GEONEAR  field=... 
#   Sort: {}Proj: {}  planner returned error :: caused by :: unable to find
#   index for $geoNear query
# The frame names the probe's own namespace, so the answer is pinned by its
# code and its frame rather than by the namespace it names.
PLANNER_291 = "err 291 NoQueryExecutionPlans error enumerating plans for query: ns="


def same(answer, expected):
    """The answer as the record quotes it; a 291 is pinned by its frame."""
    if expected == PLANNER_291:
        return answer.startswith(PLANNER_291)
    return answer == expected

EXPECTED = {
    "geonear_legacy_near_on_a_2d_index": (
        "ok [(1, 0.0), (3, 1.0), (2, 1.0)]",
        "ok [(1, 0.0), (2, 1.0), (3, 1.0)]"),
    "geonear_legacy_near_on_a_2dsphere_index": (
        PLANNER_291,
        PLANNER_291),
    "geonear_geojson_near_on_a_2d_index": (
        PLANNER_291,
        PLANNER_291),
    "geonear_geojson_near_on_a_2dsphere_index": (
        "ok [(1, 0.0), (2, 111318.84502145034), (3, 111318.84502145034)]",
        "ok [(1, 0.0), (2, 111318.84502145034), (3, 111318.84502145034)]"),
    "geonear_legacy_near_with_a_max_distance": (
        "ok [(1, 0.0)]",
        "ok [(1, 0.0)]"),
    "geonear_legacy_near_with_a_min_distance": (
        "ok [(3, 1.0), (2, 1.0)]",
        "ok [(2, 1.0), (3, 1.0)]"),
    "geonear_legacy_near_with_a_distance_multiplier": (
        "ok [(1, 0.0), (3, 2.0), (2, 2.0)]",
        "ok [(1, 0.0), (2, 2.0), (3, 2.0)]"),
    "geonear_legacy_near_spherical_on_a_2d_index": (
        "ok [(1, 0.0), (3, 0.017453292519943295), (2, 0.017453292519943295)]",
        "ok [(1, 0.0), (2, 0.017453292519943295), (3, 0.017453292519943295)]"),
    "geonear_legacy_near_spherical_on_a_2dsphere_index": (
        "ok [(1, 0.0), (2, 0.017453292519943295), (3, 0.017453292519943295)]",
        "ok [(1, 0.0), (2, 0.017453292519943295), (3, 0.017453292519943295)]"),
    "geonear_legacy_near_with_a_query": (
        "ok [(3, 1.0), (2, 1.0)]",
        "ok [(2, 1.0), (3, 1.0)]"),
    "geonear_the_tie_on_a_2d_index": (
        "ok [(5, 1.0), (3, 1.0), (1, 1.0), (7, 1.0), (4, 1.00000000000064), (2, 1.00000000000064), (8, 1.00000000000064), (6, 1.00000000000064)]",
        "ok [(1, 1.0), (3, 1.0), (5, 1.0), (7, 1.0), (2, 1.00000000000064), (4, 1.00000000000064), (6, 1.00000000000064), (8, 1.00000000000064)]"),
    "geonear_the_tie_on_a_2dsphere_index": (
        "ok [(6, 111317.43208138888), (4, 111317.43208138888), (2, 111317.43208138888), (8, 111317.43208138888), (5, 111318.84502145034), (3, 111318.84502145034), (1, 111318.84502145034), (7, 111318.84502145034)]",
        "ok [(2, 111317.43208138888), (4, 111317.43208138888), (6, 111317.43208138888), (8, 111317.43208138888), (1, 111318.84502145034), (3, 111318.84502145034), (5, 111318.84502145034), (7, 111318.84502145034)]"),
    "geonear_without_a_near_argument": (
        "err 5860400 Location5860400 $geoNear requires a 'near' argument",
        "err 5860400 Location5860400 $geoNear requires a 'near' argument"),
    "geonear_with_a_near_that_is_not_a_point": (
        "err 5860401 Location5860401 $geoNear requires near argument to be a GeoJSON object or a legacy point(array)",
        "err 5860401 Location5860401 $geoNear requires near argument to be a GeoJSON object or a legacy point(array)"),
    "geonear_with_a_non_string_key": (
        "err 14 TypeMismatch $geoNear parameter 'key' must be of type string but found type: int",
        "err 14 TypeMismatch $geoNear parameter 'key' must be of type string but found type: int"),
    "geonear_with_a_non_string_include_locs": (
        "err 16607 Location16607 $geoNear requires that 'includeLocs' option is a String",
        "err 16607 Location16607 $geoNear requires that 'includeLocs' option is a String"),
    "geonear_with_an_unknown_argument": (
        "err 2 BadValue Unknown argument to $geoNear: zzUnknown",
        "err 2 BadValue Unknown argument to $geoNear: zzUnknown"),
    "geonear_without_a_geo_index": (
        PLANNER_291,
        PLANNER_291),
    "geonear_the_tie_inserted_in_reverse": (
        "ok [(5, 1.0), (3, 1.0), (1, 1.0), (7, 1.0), (4, 1.00000000000064), (2, 1.00000000000064), (8, 1.00000000000064), (6, 1.00000000000064)]",
        "ok [(7, 1.0), (5, 1.0), (3, 1.0), (1, 1.0), (8, 1.00000000000064), (6, 1.00000000000064), (4, 1.00000000000064), (2, 1.00000000000064)]"),
    "geonear_with_a_non_string_distance_field": (
        "err 16606 Location16606 $geoNear requires that the 'distanceField' option is a String",
        "err 16606 Location16606 $geoNear requires that the 'distanceField' option is a String"),
    "geonear_with_a_collation": (
        "err 40227 Location40227 $geoNear does not accept the 'collation' parameter. Instead, specify a collation for the entire aggregation command.",
        "err 40227 Location40227 $geoNear does not accept the 'collation' parameter. Instead, specify a collation for the entire aggregation command."),
    "geonear_with_a_non_numeric_max_distance": (
        "err 14 TypeMismatch $geoNear requires $maxDistance to evaluate to a number",
        "err 14 TypeMismatch $geoNear requires $maxDistance to evaluate to a number"),
    "geonear_with_a_non_numeric_min_distance": (
        "err 14 TypeMismatch $geoNear requires $minDistance to evaluate to a number",
        "err 14 TypeMismatch $geoNear requires $minDistance to evaluate to a number"),
    "geonear_with_a_non_numeric_distance_multiplier": (
        "err 14 TypeMismatch distanceMultiplier must be a number",
        "err 14 TypeMismatch distanceMultiplier must be a number"),
    "geonear_with_a_query_that_is_not_a_document": (
        "err 14 TypeMismatch query must be an object",
        "err 14 TypeMismatch query must be an object"),
    "geonear_on_a_collection_that_does_not_exist": (
        "err 26 NamespaceNotFound $geoNear needs a collection to run, but geo_geonear_probe.no_such_collection does not exist",
        "err 26 NamespaceNotFound $geoNear needs a collection to run, but geo_geonear_probe.no_such_collection does not exist"),
    "geonear_with_a_legacy_array_of_one": (
        "err 2 BadValue invalid point provided to geo near query: { 0: 1.0 }",
        "err 2 BadValue invalid point provided to geo near query: { 0: 1.0 }"),
    "geonear_with_a_legacy_array_of_four": (
        "err 2 BadValue invalid point provided to geo near query: { 0: 1.0, 1: 2.0, 2: 3.0, 3: 4.0 }",
        "err 2 BadValue invalid point provided to geo near query: { 0: 1.0, 1: 2.0, 2: 3.0, 3: 4.0 }"),
    "geonear_with_a_legacy_object_near": (
        "ok [(1, 0.0), (3, 1.0), (2, 1.0)]",
        "ok [(1, 0.0), (2, 1.0), (3, 1.0)]"),
    "geonear_with_a_geojson_point_that_has_no_coordinates": (
        "err 2 BadValue invalid point provided to geo near query: { type: \"Point\" }",
        "err 2 BadValue invalid point provided to geo near query: { type: \"Point\" }"),
    "geonear_with_a_geojson_polygon_near": (
        "err 2 BadValue invalid point provided to geo near query: { type: \"Polygon\", coordinates: [ [ [ 0.0, 0.0 ], [ 1.0, 0.0 ], [ 1.0, 1.0 ], [ 0.0, 0.0 ] ] ] }",
        "err 2 BadValue invalid point provided to geo near query: { type: \"Polygon\", coordinates: [ [ [ 0.0, 0.0 ], [ 1.0, 0.0 ], [ 1.0, 1.0 ], [ 0.0, 0.0 ] ] ] }"),
    "geonear_with_a_spherical_that_is_a_number": (
        "ok [(1, 0.0), (3, 0.017453292519943295), (2, 0.017453292519943295)]",
        "ok [(1, 0.0), (2, 0.017453292519943295), (3, 0.017453292519943295)]"),
    "geonear_with_a_spherical_that_is_a_string": (
        "ok [(1, 0.0), (3, 0.017453292519943295), (2, 0.017453292519943295)]",
        "ok [(1, 0.0), (2, 0.017453292519943295), (3, 0.017453292519943295)]"),
    "geonear_with_a_spherical_that_is_null": (
        "ok [(1, 0.0), (3, 1.0), (2, 1.0)]",
        "ok [(1, 0.0), (2, 1.0), (3, 1.0)]"),
    "geonear_with_two_unknown_arguments": (
        "err 2 BadValue Unknown argument to $geoNear: zzz",
        "err 2 BadValue Unknown argument to $geoNear: zzz"),
    "geonear_with_a_unique_docs_option": (
        "ok [(1, 0.0), (3, 1.0), (2, 1.0)]",
        "ok [(1, 0.0), (2, 1.0), (3, 1.0)]"),
    "geonear_with_a_legacy_object_near_of_three_keys": (
        "ok [(1, 0.0), (3, 1.0), (2, 1.0)]",
        "ok [(1, 0.0), (2, 1.0), (3, 1.0)]"),
}
# The distances the record quotes. Every distance of the measurement is one
# of them -- no other distance appears anywhere.
DISTANCES = [
    0.0, 1.0, 2.0, 111318.84502145034, 111317.43208138888,
    0.017453292519943295, 1.00000000000064,
]

# The codes mongod answers for the stage's own shape, with its own messages.
REFUSALS = {
    "geonear_without_a_near_argument":
        "err 5860400 Location5860400 $geoNear requires a 'near' argument",
    "geonear_with_a_near_that_is_not_a_point":
        "err 5860401 Location5860401 $geoNear requires near argument to be a "
        "GeoJSON object or a legacy point(array)",
    "geonear_with_a_non_string_key":
        "err 14 TypeMismatch $geoNear parameter 'key' must be of type string "
        "but found type: int",
    "geonear_with_a_non_string_distance_field":
        "err 16606 Location16606 $geoNear requires that the 'distanceField' "
        "option is a String",
    "geonear_with_a_non_string_include_locs":
        "err 16607 Location16607 $geoNear requires that 'includeLocs' option "
        "is a String",
    "geonear_with_a_non_numeric_distance_multiplier":
        "err 14 TypeMismatch distanceMultiplier must be a number",
    "geonear_with_a_non_numeric_max_distance":
        "err 14 TypeMismatch $geoNear requires $maxDistance to evaluate to a number",
    "geonear_with_a_non_numeric_min_distance":
        "err 14 TypeMismatch $geoNear requires $minDistance to evaluate to a number",
    "geonear_with_a_query_that_is_not_a_document":
        "err 14 TypeMismatch query must be an object",
    "geonear_with_a_collation":
        "err 40227 Location40227 $geoNear does not accept the 'collation' "
        "parameter. Instead, specify a collation for the entire aggregation command.",
    "geonear_with_an_unknown_argument":
        "err 2 BadValue Unknown argument to $geoNear: zzUnknown",
    "geonear_without_a_geo_index":
        PLANNER_291,
    "geonear_legacy_near_on_a_2dsphere_index":
        PLANNER_291,
    "geonear_geojson_near_on_a_2d_index":
        PLANNER_291,
    "geonear_on_a_collection_that_does_not_exist":
        "err 26 NamespaceNotFound $geoNear needs a collection to run, but "
        "geo_geonear_probe.no_such_collection does not exist",
    "geonear_with_a_legacy_array_of_one":
        "err 2 BadValue invalid point provided to geo near query: { 0: 1.0 }",
    "geonear_with_a_legacy_array_of_four":
        "err 2 BadValue invalid point provided to geo near query: "
        "{ 0: 1.0, 1: 2.0, 2: 3.0, 3: 4.0 }",
    "geonear_with_a_geojson_point_that_has_no_coordinates":
        'err 2 BadValue invalid point provided to geo near query: { type: "Point" }',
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


def items_of(text):
    """The (id, distance) items of an answer, or None for a refusal."""
    if not text.startswith("ok ["):
        return None
    return ast.literal_eval(text[3:])


def verdict_of(mongo, kdb):
    """The verdict of one pair of answers.

    The ORDER of the equidistant documents is a known, documented difference
    (the index cell order against the insertion order), so it gets its own
    verdict: the same items, a different order.
    """
    if mongo == kdb:
        return "agree"
    mongo_items = items_of(mongo)
    kdb_items = items_of(kdb)
    if mongo_items is not None and kdb_items is not None:
        if sorted(mongo_items) == sorted(kdb_items):
            return "order-differs"
        return "answer-differs"
    if mongo.startswith("err") and kdb.startswith("err"):
        return "refuses-differ"
    return "one-refuses"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default="scripts/perf-campaign/results/2026-12-13")
    args = ap.parse_args()
    raw = os.path.join(args.results_dir, "geo-near-stage-raw.txt")
    if not os.path.exists(raw):
        print("missing raw output: %s" % raw)
        return 1
    order, cases = parse_raw(raw)
    checker = Checker()

    checker.check("case count", len(order), CASES)
    verdicts = {}
    for title in order:
        verdict = cases[title]["verdict"]
        verdicts[verdict] = verdicts.get(verdict, 0) + 1
    checker.check("agree count", verdicts.get("agree", 0), AGREE)
    checker.check("order-differs count", verdicts.get("order-differs", 0),
                  ORDER_DIFFERS)
    checker.check("one-refuses count", verdicts.get("one-refuses", 0),
                  ONE_REFUSES)
    checker.check("refuses-differ count", verdicts.get("refuses-differ", 0),
                  REFUSES_DIFFER)
    checker.check("answer-differs count", verdicts.get("answer-differs", 0),
                  ANSWER_DIFFERS)
    checker.check("no other verdict",
                  sorted(v for v in verdicts if v not in
                         ("agree", "order-differs", "one-refuses",
                          "refuses-differ", "answer-differs")), [])

    for title, (mongo, kdb) in EXPECTED.items():
        if title not in cases:
            checker.check("%s present" % title, False, True)
            continue
        checker.check("%s mongod" % title, same(cases[title]["mongod"], mongo), True)
        checker.check("%s kryptondb" % title, same(cases[title]["kryptondb"], kdb), True)
        checker.check("%s verdict" % title, cases[title]["verdict"],
                      verdict_of(mongo, kdb))

    # The record's central claim: the DISTANCES are identical on the two
    # sides of every case -- only the order of the equidistant documents
    # differs. So the multiset of (id, distance) pairs is the same.
    for title in order:
        mongo_items = items_of(cases[title]["mongod"])
        kdb_items = items_of(cases[title]["kryptondb"])
        if mongo_items is None or kdb_items is None:
            continue
        checker.check("%s the same distances" % title,
                      sorted(mongo_items), sorted(kdb_items))

    # And the distances of the whole measurement are exactly the ones the
    # record quotes -- no other distance appears anywhere.
    seen = set()
    for title in order:
        for side in ("mongod", "kryptondb"):
            for _, distance in (items_of(cases[title][side]) or []):
                seen.add(distance)
    checker.check("the distances of the measurement", sorted(seen),
                  sorted(DISTANCES))

    # Every refusal the record quotes, with mongod's own code and message,
    # on BOTH sides -- and the same codes inside the expected table.
    for title, refusal in REFUSALS.items():
        if title not in cases:
            checker.check("%s present" % title, False, True)
            continue
        checker.check("%s mongod" % title, same(cases[title]["mongod"], refusal), True)
        checker.check("%s kryptondb" % title, same(cases[title]["kryptondb"], refusal), True)

    print("checks: %d passed, %d failed" % (checker.passed, len(checker.failed)))
    for failure in checker.failed:
        print("  FAIL %s" % failure)
    return 1 if checker.failed else 0


if __name__ == "__main__":
    sys.exit(main())
