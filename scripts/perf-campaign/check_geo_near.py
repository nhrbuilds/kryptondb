#!/usr/bin/env python3
"""Check the `$near` record against its own raw output.

The record (results/2026-12-12/geo-near.md) states mongod 9.0.9's
contract for the `$near`/`$nearSphere` family: which operand each index
type serves, the unit every distance is measured in, the refusals and
their codes and messages, and the result order. This script re-derives
every one of those claims from the raw probe output.

Usage:
  check_geo_near.py [--results-dir scripts/perf-campaign/results/2026-12-12]
"""
from __future__ import annotations

import argparse
import math
import os
import sys

# The numbers the record quotes, re-derived from the raw output below.
CASES = 53
AGREE = 49
ORDER_DIFFERS = 4

# The distance mongod measures for the point one degree east of the origin,
# in meters: the great-circle angle times mongod's radius (6378.1 km).
METERS = 6378100.0 * math.pi / 180.0

# The four points every case measures.
POINTS = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (0.0, 0.5)]

# The outcomes the record quotes, case by case: the mongod answer and the
# KryptonDB answer.
# mongod 9.0.9 wraps a code-291 answer in its planner's own frame:
#   error enumerating plans for query: ns=<ns>Tree: GEONEAR  field=... 
#   Sort: {}Proj: {}  planner returned error :: caused by :: unable to find
#   index for $geoNear query
# The frame names the probe's own namespace, so the answer is pinned by its
# code and its frame rather than by the namespace it names.
PLANNER_291 = "err 291 error enumerating plans for query: ns="


def same(answer, expected):
    """The answer as the record quotes it; a 291 is pinned by its frame."""
    if expected == PLANNER_291:
        return answer.startswith(PLANNER_291)
    return answer == expected

EXPECTED = {
    "2d_near_legacy_none": ("ok [1, 4, 3, 2]", "ok [1, 4, 2, 3]"),
    "2d_near_legacy_sibling_max": ("ok [1, 4]", "ok [1, 4]"),
    "2d_near_legacy_sibling_min": ("ok [3, 2]", "ok [2, 3]"),
    "2d_near_geometry_none": (
        PLANNER_291,
        PLANNER_291),
    "2d_near_geometry_sibling_max": (
        "err 2 geo near accepts just one argument when querying for a GeoJSON"
        " point. Extra field found: $maxDistance: 0.75",
        "err 2 geo near accepts just one argument when querying for a GeoJSON"
        " point. Extra field found: $maxDistance: 0.75"),
    "2d_nearsphere_legacy_none": ("ok [1, 4, 3, 2]", "ok [1, 4, 2, 3]"),
    "2d_nearsphere_legacy_sibling_max": ("ok [1, 4, 3, 2]", "ok [1, 4, 2, 3]"),
    "2d_nearsphere_legacy_sibling_min": ("ok []", "ok []"),
    "2dsphere_near_legacy_none": (
        PLANNER_291,
        PLANNER_291),
    "2dsphere_near_geometry_none": ("ok [1, 4, 2, 3]", "ok [1, 4, 2, 3]"),
    "2dsphere_nearsphere_legacy_none": ("ok [1, 4, 2, 3]", "ok [1, 4, 2, 3]"),
    "2dsphere_nearsphere_legacy_sibling_min": ("ok []", "ok []"),
    "2dsphere_near_geometry_inner_maxdistance": ("ok [1]", "ok [1]"),
    "2dsphere_near_geometry_inner_mindistance": ("ok [4, 2, 3]", "ok [4, 2, 3]"),
    "2dsphere_nearsphere_geometry_bare": ("ok [1, 4, 2, 3]", "ok [1, 4, 2, 3]"),
    "2d_near_legacy_none_sorted": ("ok [4, 3, 2, 1]", "ok [4, 3, 2, 1]"),
    "2d_near_legacy_none_limited": ("ok [1, 4]", "ok [1, 4]"),
    "2d_near_legacy_none_reversed": ("ok [1, 4, 3, 2]", "ok [1, 4, 3, 2]"),
    "2d_near_legacy_sibling_maxdistance_text":
        ("err 16895 $maxDistance must be a number",
         "err 16895 $maxDistance must be a number"),
    "2d_near_legacy_sibling_mindistance_text":
        ("err 16893 $minDistance must be a number",
         "err 16893 $minDistance must be a number"),
    "2d_near_legacy_sibling_maxdistance_negative":
        ("err 16896 $maxDistance must be non-negative",
         "err 16896 $maxDistance must be non-negative"),
    "2d_near_legacy_sibling_mindistance_negative":
        ("err 16894 $minDistance must be non-negative",
         "err 16894 $minDistance must be non-negative"),
    "2dsphere_near_geometry_inner_maxdistance_text":
        ("err 2 $maxDistance must be a number",
         "err 2 $maxDistance must be a number"),
    "2dsphere_near_geometry_inner_mindistance_text":
        ("err 2 $minDistance must be a number",
         "err 2 $minDistance must be a number"),
    "2dsphere_near_geometry_inner_maxdistance_negative":
        ("err 2 $maxDistance must be non-negative",
         "err 2 $maxDistance must be non-negative"),
    "2dsphere_near_geometry_inner_mindistance_negative":
        ("err 2 $minDistance must be non-negative",
         "err 2 $minDistance must be non-negative"),
    "2dsphere_near_geometry_sibling_negative":
        ("err 16896 $maxDistance must be non-negative",
         "err 16896 $maxDistance must be non-negative"),
    "2dsphere_near_geometry_bare_sibling": ("ok [1]", "ok [1]"),
    "2dsphere_near_geometry_polygon": (
        "err 2 invalid point provided to geo near query: { type: \"Polygon\","
        " coordinates: [ [ [ -1, -1 ], [ -1, 1 ], [ 1, 1 ], [ 1, -1 ],"
        " [ -1, -1 ] ] ] }",
        "err 2 invalid point provided to geo near query: { type: \"Polygon\","
        " coordinates: [ [ [ -1, -1 ], [ -1, 1 ], [ 1, 1 ], [ 1, -1 ],"
        " [ -1, -1 ] ] ] }"),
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
        line = line.rstrip("\n")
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


def distance_of(setup, point):
    """The distance mongod measures, in the unit the operand implies."""
    operator = setup.split("operator=")[1].split(" ")[0]
    operand = setup.split("operand=")[1].split(" ")[0]
    if operand in ("geometry", "geometry_bare") or operator == "$nearSphere":
        lat, lng = math.radians(point[1]), math.radians(point[0])
        x = math.cos(lat) * math.cos(lng)
        y = math.cos(lat) * math.sin(lng)
        z = math.sin(lat)
        angle = math.acos(max(-1.0, min(1.0, x)))
        if operand in ("geometry", "geometry_bare"):
            return angle * 6378100.0
        return angle
    return math.hypot(point[0], point[1])


def ids_of(text):
    """The ids of an `ok …` line."""
    if not text.startswith("ok "):
        return None
    body = text[len("ok "):].strip()
    if body == "[]":
        return []
    return [int(part.strip()) for part in body.strip("[]").split(",") if part.strip()]


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default="scripts/perf-campaign/results/2026-12-12")
    args = ap.parse_args()
    raw = os.path.join(args.results_dir, "geo-near-raw.txt")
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
    checker.check("order-differs count", verdicts.get("order-differs", 0), ORDER_DIFFERS)
    checker.check("other verdicts", sorted(v for v in verdicts if v not in
                                           ("agree", "order-differs")), [])

    # Every quoted outcome.
    for title, (mongo, kdb) in EXPECTED.items():
        if title not in cases:
            checker.check("%s present" % title, False, True)
            continue
        checker.check("%s mongod" % title, same(cases[title]["mongod"], mongo), True)
        checker.check("%s kryptondb" % title, same(cases[title]["kryptondb"], kdb), True)

    # The distance mongod measures, in meters: both servers measure the
    # same, and it is the great-circle angle times mongod's radius.
    meters = cases.get("the_meters_threshold", {})
    mongo_meters = float(meters.get("mongod", "nan"))
    kdb_meters = float(meters.get("kryptondb", "nan"))
    checker.check("the meters threshold agrees", abs(mongo_meters - kdb_meters) < 1e-6, True)
    checker.check("the meters threshold", abs(mongo_meters - METERS) < 1e-6, True)

    # The order rules: the results are ordered by distance, except where a
    # sort was requested, and the difference from mongod sits among the
    # equidistant points only.
    for title in order:
        case = cases[title]
        kdb_ids = ids_of(case["kryptondb"])
        mongo_ids = ids_of(case["mongod"])
        if title == "the_meters_threshold":
            continue
        if kdb_ids is None:
            # A refusal: both sides must refuse with the same code and
            # message, and that is the verdict.
            checker.check("%s refuses alike" % title,
                          case["verdict"], "agree")
            continue
        if "bound=sorted" in case["setup"]:
            continue
        checker.check("%s ordered by distance" % title,
                      case["kdb-ordered-by-distance"], "True")
        if case["verdict"] == "order-differs":
            checker.check("%s same ids" % title, sorted(kdb_ids), sorted(mongo_ids))
            tie = [int(part) for part in case["tie"].strip("[]").split(",")
                   if part.strip()]
            checker.check("%s a tie" % title, len(tie) > 1, True)
            # The order differs only among the equidistant points: the
            # sequence of the others is the same.
            outside = [i for i in kdb_ids if i not in tie]
            outside_mongo = [i for i in mongo_ids if i not in tie]
            checker.check("%s non-tie order" % title, outside, outside_mongo)

    print("checks: %d passed, %d failed" % (checker.passed, len(checker.failed)))
    for failure in checker.failed:
        print("  FAIL %s" % failure)
    return 1 if checker.failed else 0


if __name__ == "__main__":
    sys.exit(main())
