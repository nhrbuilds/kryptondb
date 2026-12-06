#!/usr/bin/env python3
"""Check the `$geoNear` stage record against its own raw output.

The record (results/2026-12-06/geo-near-stage.md) states mongod 8.3.9's
answers for the `$geoNear` stage: which operand rides which index, what the
distance measures, and the order of the equidistant documents. This script
re-derives every one of those claims from the raw probe output.

The expected answers below are the measured ones, written out by hand from the
reference server -- not generated from the raw file -- so the checker fails if
the raw output ever drifts from the record.

Usage:
  check_geo_near_stage.py [--results-dir scripts/perf-campaign/results/2026-12-06]
"""
from __future__ import annotations

import argparse
import ast
import os
import sys

# The numbers the record quotes.
CASES = 19
AGREE = 5
ORDER_DIFFERS = 8
ONE_REFUSES = 3
REFUSES_DIFFER = 3
ANSWER_DIFFERS = 0

# The outcomes the record quotes, case by case: the mongod answer and the
# KryptonDB answer.
EXPECTED = {
    "geonear_legacy_near_on_a_2d_index": (
        "ok [(1, 0.0), (3, 1.0), (2, 1.0)]",
        "ok [(1, 0.0), (2, 1.0), (3, 1.0)]"),
    "geonear_legacy_near_on_a_2dsphere_index": (
        "err 291 NoQueryExecutionPlans unable to find index for $geoNear query",
        "err 291 NoQueryExecutionPlans unable to find index for $geoNear query"),
    "geonear_geojson_near_on_a_2d_index": (
        "err 291 NoQueryExecutionPlans unable to find index for $geoNear query",
        "err 291 NoQueryExecutionPlans unable to find index for $geoNear query"),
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
        "ok [(5, 1.0), (3, 1.0), (1, 1.0), (7, 1.0), (4, 1.00000000000064), "
        "(2, 1.00000000000064), (8, 1.00000000000064), (6, 1.00000000000064)]",
        "ok [(1, 1.0), (3, 1.0), (5, 1.0), (7, 1.0), (2, 1.00000000000064), "
        "(4, 1.00000000000064), (6, 1.00000000000064), (8, 1.00000000000064)]"),
    "geonear_without_a_near_argument": (
        "err 5860400 Location5860400 $geoNear requires a 'near' argument",
        "err 2 BadValue Point must be an array or object, instead got type null"),
    "geonear_with_a_near_that_is_not_a_point": (
        "err 5860401 Location5860401 $geoNear requires near argument to be a "
        "GeoJSON object or a legacy point(array)",
        "err 2 BadValue Point must be an array or object, instead got type int"),
    "geonear_with_a_non_string_key": (
        "err 14 TypeMismatch $geoNear parameter 'key' must be of type string "
        "but found type: int",
        "ok [(1, 0.0), (2, 1.0), (3, 1.0)]"),
    "geonear_with_a_non_string_include_locs": (
        "err 16607 Location16607 $geoNear requires that 'includeLocs' option is a String",
        "ok [(1, 0.0), (2, 1.0), (3, 1.0)]"),
    "geonear_with_an_unknown_argument": (
        "err 2 BadValue Unknown argument to $geoNear: zzUnknown",
        "ok [(1, 0.0), (2, 1.0), (3, 1.0)]"),
    "geonear_without_a_geo_index": (
        "err 291 NoQueryExecutionPlans unable to find index for $geoNear query",
        "err 27 IndexNotFound $geoNear requires a 2d or 2dsphere index, but none were found"),
    "geonear_the_tie_inserted_in_reverse": (
        "ok [(5, 1.0), (3, 1.0), (1, 1.0), (7, 1.0), (4, 1.00000000000064), "
        "(2, 1.00000000000064), (8, 1.00000000000064), (6, 1.00000000000064)]",
        "ok [(7, 1.0), (5, 1.0), (3, 1.0), (1, 1.0), (8, 1.00000000000064), "
        "(6, 1.00000000000064), (4, 1.00000000000064), (2, 1.00000000000064)]"),
    "geonear_the_tie_on_a_2dsphere_index": (
        "ok [(6, 111317.43208138888), (4, 111317.43208138888), "
        "(2, 111317.43208138888), (8, 111317.43208138888), "
        "(5, 111318.84502145034), (3, 111318.84502145034), "
        "(1, 111318.84502145034), (7, 111318.84502145034)]",
        "ok [(2, 111317.43208138888), (4, 111317.43208138888), "
        "(6, 111317.43208138888), (8, 111317.43208138888), "
        "(1, 111318.84502145034), (3, 111318.84502145034), "
        "(5, 111318.84502145034), (7, 111318.84502145034)]"),
}

# The claim the record's headline rests on: every distance of every case is
# identical on the two sides -- only the order of the equidistant documents
# differs. The distances are checked one by one below.
DISTANCES = [
    0.0, 1.0, 2.0, 111318.84502145034, 111317.43208138888,
    0.017453292519943295, 1.00000000000064,
]

# The code mongod answers when the operand and the index do not go together.
NO_PLAN = "err 291 NoQueryExecutionPlans unable to find index for $geoNear query"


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
    """The verdict of one pair of answers."""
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
                    default="scripts/perf-campaign/results/2026-12-06")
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
        checker.check("%s mongo" % title, cases[title]["mongo"], mongo)
        checker.check("%s kdb" % title, cases[title]["kdb"], kdb)
        checker.check("%s verdict" % title, cases[title]["verdict"],
                      verdict_of(mongo, kdb))

    # The record's central claim: the DISTANCES are identical on the two
    # sides of every case -- only the order of the equidistant documents
    # differs. So the multiset of (id, distance) pairs is the same.
    for title in order:
        mongo_items = items_of(cases[title]["mongo"])
        kdb_items = items_of(cases[title]["kdb"])
        if mongo_items is None or kdb_items is None:
            continue
        checker.check("%s the same distances" % title,
                      sorted(mongo_items), sorted(kdb_items))

    # And the distances of the whole measurement are exactly the ones the
    # record quotes -- no other distance appears anywhere.
    seen = set()
    for title in order:
        for side in ("mongo", "kdb"):
            for _, distance in (items_of(cases[title][side]) or []):
                seen.add(distance)
    checker.check("the distances of the measurement", sorted(seen),
                  sorted(DISTANCES))

    # The refusals the record quotes, with mongod's own codes.
    for title in ("geonear_legacy_near_on_a_2dsphere_index",
                  "geonear_geojson_near_on_a_2d_index"):
        checker.check("%s refuses with 291" % title,
                      cases[title]["mongo"], NO_PLAN)
        checker.check("%s refuses with 291 (kdb)" % title,
                      cases[title]["kdb"], NO_PLAN)

    print("checks: %d passed, %d failed" % (checker.passed, len(checker.failed)))
    for failure in checker.failed:
        print("  FAIL %s" % failure)
    return 1 if checker.failed else 0


if __name__ == "__main__":
    sys.exit(main())
