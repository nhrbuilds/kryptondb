#!/usr/bin/env python3
"""The `$near`/`$nearSphere` family: mongod 8.3.9's contract, measured.

Phase 4a of the 1.1.0 parity plan. The plan asked for the whole matrix
before the phase could be shaped: the two index types, the two operators,
the two operand forms (a legacy coordinate pair and a GeoJSON point), the
distance bounds (as a sibling of `$near` and inside the operand), and the
result order.

The measurement says:

* a legacy pair is served by a `2d` index, and by a `2dsphere` index too
  for `$nearSphere` only; `$near` on a `2dsphere` index wants a GeoJSON
  point (code 291 otherwise);
* a GeoJSON point is served by a `2dsphere` index only (code 291 on a
  `2d` index);
* the distance UNIT follows the operand, not the index: a legacy pair
  measures in coordinate units for `$near` and in radians for
  `$nearSphere`, a GeoJSON point in meters;
* a bound beside a GeoJSON operand is refused (code 2, "just one
  argument"); the same bound INSIDE the operand is accepted;
* the results come back ordered by distance; the equidistant ones keep
  mongod's index-internal order, which KryptonDB cannot reproduce.

Every case runs on its own collection against both servers.

Usage:
  probe_geo_near.py [--mongo-port 27099] [--kryptondb-port 27199]
                    [--out <raw output file>]
"""
from __future__ import annotations

import argparse
import os
import sys

from pymongo import MongoClient
from pymongo.errors import OperationFailure

DB = "geo_near_probe"

ORIGIN = {"type": "Point", "coordinates": [0.0, 0.0]}

# The four points every case measures: the origin, a point one unit east,
# a point one unit north, and a point half a unit north. The two at
# distance 1 are the equidistant pair.
LEGACY_POINTS = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (0.0, 0.5)]
GEOJSON_POINTS = [{"type": "Point", "coordinates": list(p)} for p in LEGACY_POINTS]


def build_cases():
    """The case list: (title, index type, operator, operand, bound) tuples."""
    cases = []
    for index_type in ("2d", "2dsphere"):
        for operator in ("$near", "$nearSphere"):
            for operand in ("legacy", "geometry"):
                for bound in ("none", "sibling_max", "sibling_min"):
                    cases.append(("%s_%s_%s_%s"
                                  % (index_type, operator[1:].lower(),
                                     operand, bound),
                                  index_type, operator, operand, bound))
    # The bound INSIDE the operand document: the GeoJSON form's own way.
    for operator in ("$near", "$nearSphere"):
        for bound in ("$maxDistance", "$minDistance"):
            cases.append(("2dsphere_%s_geometry_inner_%s"
                          % (operator[1:].lower(), bound[1:].lower()),
                          "2dsphere", operator, "geometry", "inner_" + bound))
    # A bare GeoJSON point, without the `$geometry` wrapper.
    cases.append(("2dsphere_nearsphere_geometry_bare",
                  "2dsphere", "$nearSphere", "geometry_bare", "none"))
    cases.append(("2dsphere_near_geometry_bare",
                  "2dsphere", "$near", "geometry_bare", "none"))
    # A requested sort wins over the distance order.
    cases.append(("2d_near_legacy_none_sorted",
                  "2d", "$near", "legacy", "sorted"))
    # A limited find orders by distance too.
    cases.append(("2d_near_legacy_none_limited",
                  "2d", "$near", "legacy", "limited"))
    # The same points, inserted in reverse: mongod's order of the
    # equidistant ones does not follow the insertion order, ours does.
    cases.append(("2d_near_legacy_none_reversed",
                  "2d", "$near", "legacy", "reversed"))
    # The bounds: mongod's own codes beside the operand, its BadValue
    # inside it.
    for operator in ("$near", "$nearSphere"):
        for bound in ("$maxDistance", "$minDistance"):
            for bad in ("text", "negative"):
                cases.append(("2d_%s_legacy_sibling_%s_%s"
                              % (operator[1:].lower(), bound[1:].lower(), bad),
                              "2d", operator, "legacy",
                              "sibling_%s_%s" % (bound, bad)))
                cases.append(("2dsphere_%s_geometry_inner_%s_%s"
                              % (operator[1:].lower(), bound[1:].lower(), bad),
                              "2dsphere", operator, "geometry",
                              "inner_%s_%s" % (bound, bad)))
    # The bound's validity comes before the "just one argument" rule.
    cases.append(("2dsphere_near_geometry_sibling_negative",
                  "2dsphere", "$near", "geometry", "sibling_$maxDistance_negative"))
    # A bare GeoJSON point takes a sibling; a polygon is not a point.
    cases.append(("2dsphere_near_geometry_bare_sibling",
                  "2dsphere", "$near", "geometry_bare", "sibling_max"))
    cases.append(("2dsphere_near_geometry_polygon",
                  "2dsphere", "$near", "geometry_polygon", "none"))
    return cases


def the_filter(operator, operand, bound):
    """The filter of one case."""
    if operand == "legacy":
        near = [0.0, 0.0]
    elif operand == "geometry_bare":
        near = dict(ORIGIN)
    elif operand == "geometry_polygon":
        near = {"type": "Polygon",
                "coordinates": [[[-1, -1], [-1, 1], [1, 1], [1, -1], [-1, -1]]]}
    else:
        near = {"$geometry": dict(ORIGIN)}
    clause = {operator: near}
    if bound == "sibling_max":
        clause["$maxDistance"] = 0.75
    elif bound == "sibling_min":
        clause["$minDistance"] = 0.75
    elif bound.startswith("sibling_"):
        # "sibling_$maxDistance_text" and "sibling_$maxDistance_negative".
        name, kind = bound[len("sibling_"):].rsplit("_", 1)
        clause[name] = "x" if kind == "text" else -1
    elif bound.startswith("inner_"):
        rest = bound[len("inner_"):]
        if rest.endswith("_text"):
            name, value = rest[:-len("_text")], "x"
        elif rest.endswith("_negative"):
            name, value = rest[:-len("_negative")], -1
        else:
            name, value = rest, 0.75
        clause[operator] = {"$geometry": dict(ORIGIN), name: value}
    return {"loc": clause}


def setup(client, coll, index_type, reversed_order=False):
    """A fresh collection with the geo index and the four points."""
    db = client[DB]
    try:
        db.drop_collection(coll)
    except Exception:
        pass
    db.create_collection(coll)
    db.command({"createIndexes": coll,
                "indexes": [{"key": {"loc": index_type}, "name": "g"}]})
    points = LEGACY_POINTS if index_type == "2d" else GEOJSON_POINTS
    numbers = list(range(len(points)))
    if reversed_order:
        numbers.reverse()
    for number in numbers:
        db[coll].insert_one({"_id": number + 1, "loc": points[number]})


def run_case(client, coll, index_type, operator, operand, bound):
    """One find, as (verdict text, ids or error)."""
    setup(client, coll, index_type, bound == "reversed")
    body = {"find": coll, "filter": the_filter(operator, operand, bound),
            "projection": {"_id": 1}}
    if bound == "sorted":
        body["sort"] = {"_id": -1}
    if bound == "limited":
        body["limit"] = 2
    try:
        reply = client[DB].command(body)
        ids = [doc.get("_id") for doc in reply.get("cursor", {}).get("firstBatch", [])]
        return ("ok %r" % (ids,)), ids
    except OperationFailure as error:
        message = (error.details.get("errmsg")
                   if isinstance(error.details, dict) else str(error))
        return "err %s %s" % (error.code, message), None


def distance_of(index_type, operator, operand, point):
    """The distance mongod measures, in the unit the operand implies."""
    import math
    if operand in ("geometry", "geometry_bare") or operator == "$nearSphere":
        # The great-circle angle between the point and the origin, in
        # radians (the n-vector formula mongod's shapes.cpp uses).
        lat, lng = math.radians(point[1]), math.radians(point[0])
        x = math.cos(lat) * math.cos(lng)
        y = math.cos(lat) * math.sin(lng)
        z = math.sin(lat)
        angle = math.acos(max(-1.0, min(1.0, x)))
        if operand in ("geometry", "geometry_bare"):
            # A GeoJSON point: the great-circle distance in meters, on a
            # sphere of 6378.1 km.
            return angle * 6378100.0
        # A legacy pair with `$nearSphere`: radians.
        return angle
    # A legacy pair with `$near`: the planar distance in coordinate units.
    return math.hypot(point[0], point[1])


def order_is_by_distance(ids, index_type, operator, operand):
    """Are the ids ordered by non-decreasing distance?"""
    if not ids:
        return True
    distances = []
    for number in ids:
        point = LEGACY_POINTS[number - 1]
        distances.append(distance_of(index_type, operator, operand, point))
    return all(distances[i] <= distances[i + 1] for i in range(len(distances) - 1))


def tie_ids(index_type, operator, operand):
    """The ids at the same distance, where mongod's order and ours differ."""
    groups = {}
    for number, point in enumerate(LEGACY_POINTS):
        key = round(distance_of(index_type, operator, operand, point), 9)
        groups.setdefault(key, []).append(number + 1)
    for members in groups.values():
        if len(members) > 1:
            return members
    return []


def measure_meters_threshold(client):
    """The largest inner `$maxDistance` that still keeps the point one degree
    east of the origin: the distance mongod measures, in meters."""
    coll = "meters"
    db = client[DB]
    try:
        db.drop_collection(coll)
    except Exception:
        pass
    db.create_collection(coll)
    db.command({"createIndexes": coll,
                "indexes": [{"key": {"loc": "2dsphere"}, "name": "g"}]})
    db[coll].insert_one({"_id": 1, "loc": dict(ORIGIN)})
    db[coll].insert_one({"_id": 2, "loc": {"type": "Point", "coordinates": [1.0, 0.0]}})

    def keeps(bound):
        try:
            reply = db.command({"find": coll,
                                "filter": {"loc": {"$near": {"$geometry": dict(ORIGIN),
                                                             "$maxDistance": bound}}},
                                "projection": {"_id": 1}})
        except OperationFailure:
            return False
        ids = [doc.get("_id") for doc in reply.get("cursor", {}).get("firstBatch", [])]
        return 2 in ids

    low, high = 0.0, 1e-3
    while high < 1e9 and not keeps(high):
        low, high = high, high * 4.0
    if not keeps(high):
        return None
    for _ in range(70):
        middle = (low + high) / 2.0
        if keeps(middle):
            high = middle
        else:
            low = middle
    return high


def verdict_of(mongo_ids, kdb_ids, mongo_text, kdb_text):
    """The comparison of the two sides."""
    if mongo_text.startswith("err") or kdb_text.startswith("err"):
        if mongo_text == kdb_text:
            return "agree"
        if mongo_text.startswith("err") and kdb_text.startswith("err"):
            return "refuses-differ"
        return "one-refuses"
    if sorted(mongo_ids) == sorted(kdb_ids):
        if mongo_ids == kdb_ids:
            return "agree"
        return "order-differs"
    return "result-differs"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo-port", type=int, default=27099)
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    ap.add_argument("--out", default=None)
    args = ap.parse_args()

    mongo = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.mongo_port,
                        serverSelectionTimeoutMS=8000)
    kdb = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.kryptondb_port,
                      serverSelectionTimeoutMS=8000)
    for client in (mongo, kdb):
        try:
            client.drop_database(DB)
        except Exception:
            pass
    version = mongo.admin.command("buildInfo")["version"]
    fcv = mongo.admin.command({"getParameter": 1, "featureCompatibilityVersion": 1})

    lines = []
    counts = {}
    cases = build_cases()
    for number, (title, index_type, operator, operand, bound) in enumerate(cases):
        coll = "c_%03d" % number
        mongo_text, mongo_ids = run_case(mongo, coll, index_type, operator,
                                         operand, bound)
        kdb_text, kdb_ids = run_case(kdb, coll, index_type, operator, operand, bound)
        verdict = verdict_of(mongo_ids, kdb_ids, mongo_text, kdb_text)
        by_distance = order_is_by_distance(kdb_ids, index_type, operator, operand)
        tie = tie_ids(index_type, operator, operand)
        counts[verdict] = counts.get(verdict, 0) + 1
        lines.append("=== CASE %s" % title)
        lines.append("    verdict: %s" % verdict)
        lines.append("    setup  : index=%s operator=%s operand=%s bound=%s"
                     % (index_type, operator, operand, bound))
        lines.append("    mongo  : %s" % mongo_text)
        lines.append("    kdb    : %s" % kdb_text)
        lines.append("    kdb-ordered-by-distance: %s" % by_distance)
        lines.append("    tie    : %r" % (tie,))
        lines.append("")

    # -- the distance mongod measures, in meters --
    mongo_meters = measure_meters_threshold(mongo)
    kdb_meters = measure_meters_threshold(kdb)
    verdict = ("agree" if mongo_meters is not None and kdb_meters is not None
               and abs(mongo_meters - kdb_meters) < 1e-6 else "differs")
    counts[verdict] = counts.get(verdict, 0) + 1
    lines.append("=== CASE the_meters_threshold")
    lines.append("    verdict: %s" % verdict)
    lines.append("    mongo  : %r" % (mongo_meters,))
    lines.append("    kdb    : %r" % (kdb_meters,))
    lines.append("")

    header = [
        "# reference: mongod %s, featureCompatibilityVersion %s"
        % (version, fcv["featureCompatibilityVersion"]["version"]),
        "# kryptondb: port %d" % args.kryptondb_port,
        "# cases: %d" % (len(cases) + 1,),
    ]
    for verdict in sorted(counts):
        header.append("# %s: %d" % (verdict, counts[verdict]))
    header.append("")
    text = "\n".join(lines)
    if args.out:
        os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
        with open(args.out, "w") as handle:
            handle.write("\n".join(header))
            handle.write(text)
            handle.write("\n")
        print("# raw output written to %s" % args.out)
    else:
        print("\n".join(header))
        print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
