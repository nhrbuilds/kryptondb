#!/usr/bin/env python3
"""The `$geoNear` stage: mongod 8.3.9's answers, measured.

Phase 4c/4d of the 1.1.0 parity plan. The stage is the other geospatial
surface: it measures the distance to every document of an indexed field and
answers them nearest first. Two things are measured here -- the OPERAND and
the INDEX the two go together (a legacy pair rides a `2d` index, a GeoJSON
point a `2dsphere` one), and the ORDER of the equidistant documents.

Every case runs against both servers.

Usage:
  probe_geo_geonear.py [--mongo-port 27099] [--kryptondb-port 27199]
                        [--out <raw output file>]
"""
from __future__ import annotations

import argparse
import math
import os
import sys

from pymongo import MongoClient
from pymongo.errors import OperationFailure

DB = "geo_geonear_probe"

ORIGIN = {"type": "Point", "coordinates": [0.0, 0.0]}


def legacy_points():
    return [
        {"_id": 1, "loc": [0.0, 0.0]},
        {"_id": 2, "loc": [1.0, 0.0]},
        {"_id": 3, "loc": [0.0, 1.0]},
    ]


def geojson_points():
    return [
        {"_id": 1, "loc": {"type": "Point", "coordinates": [0.0, 0.0]}},
        {"_id": 2, "loc": {"type": "Point", "coordinates": [1.0, 0.0]}},
        {"_id": 3, "loc": {"type": "Point", "coordinates": [0.0, 1.0]}},
    ]


def tie_points():
    """Eight equidistant points, one degree apart, around the origin."""
    points = []
    for i in range(1, 9):
        angle = (i - 1) * 45
        radians = angle * 3.141592653589793 / 180.0
        points.append({
            "_id": i,
            "legacy": [round(math.cos(radians), 12),
                        round(math.sin(radians), 12)],
            "geojson": {"type": "Point",
                        "coordinates": [round(math.cos(radians), 12),
                                        round(math.sin(radians), 12)]},
        })
    return points


def build_cases():
    """The case list: (title, command body) pairs."""
    return [
        # -- the operand and the index they go together --
        ("geonear_legacy_near_on_a_2d_index",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d"}}],
          "cursor": {}}),
        ("geonear_legacy_near_on_a_2dsphere_index",
         {"aggregate": "s2ds",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d"}}],
          "cursor": {}}),
        ("geonear_geojson_near_on_a_2d_index",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": ORIGIN, "key": "loc",
                                        "distanceField": "d"}}],
          "cursor": {}}),
        ("geonear_geojson_near_on_a_2dsphere_index",
         {"aggregate": "s2ds",
          "pipeline": [{"$geoNear": {"near": ORIGIN, "key": "loc",
                                        "distanceField": "d"}}],
          "cursor": {}}),
        # -- the bounds and the multiplier, with a legacy near --
        ("geonear_legacy_near_with_a_max_distance",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d", "maxDistance": 0.5}}],
          "cursor": {}}),
        ("geonear_legacy_near_with_a_min_distance",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d", "minDistance": 0.5}}],
          "cursor": {}}),
        ("geonear_legacy_near_with_a_distance_multiplier",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d",
                                        "distanceMultiplier": 2.0}}],
          "cursor": {}}),
        ("geonear_legacy_near_spherical_on_a_2d_index",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d", "spherical": True}}],
          "cursor": {}}),
        ("geonear_legacy_near_spherical_on_a_2dsphere_index",
         {"aggregate": "s2ds",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d", "spherical": True}}],
          "cursor": {}}),
        ("geonear_legacy_near_with_a_query",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d",
                                        "query": {"_id": {"$gt": 1}}}}],
          "cursor": {}}),
        # -- the order of the equidistant documents --
        ("geonear_the_tie_on_a_2d_index",
         {"aggregate": "t2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d"}}],
          "cursor": {}}),
        ("geonear_the_tie_on_a_2dsphere_index",
         {"aggregate": "s2tie",
          "pipeline": [{"$geoNear": {"near": ORIGIN, "key": "loc",
                                        "distanceField": "d"}}],
          "cursor": {}}),
        ("geonear_without_a_near_argument",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"key": "loc", "distanceField": "d"}}],
          "cursor": {}}),
        ("geonear_with_a_near_that_is_not_a_point",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": 5, "key": "loc",
                                        "distanceField": "d"}}],
          "cursor": {}}),
        ("geonear_with_a_non_string_key",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": 5,
                                        "distanceField": "d"}}],
          "cursor": {}}),
        ("geonear_with_a_non_string_include_locs",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d",
                                        "includeLocs": 5}}],
          "cursor": {}}),
        ("geonear_with_an_unknown_argument",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d",
                                        "zzUnknown": 1}}],
          "cursor": {}}),
        ("geonear_without_a_geo_index",
         {"aggregate": "plain",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d"}}],
          "cursor": {}}),
        ("geonear_the_tie_inserted_in_reverse",
         {"aggregate": "rev2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d"}}],
          "cursor": {}}),
        ("geonear_with_a_non_string_distance_field",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": 5}}],
          "cursor": {}}),
        ("geonear_with_a_collation",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d",
                                        "collation": {"locale": "en"}}}],
          "cursor": {}}),
        ("geonear_with_a_non_numeric_max_distance",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d",
                                        "maxDistance": "2"}}],
          "cursor": {}}),
        ("geonear_with_a_non_numeric_min_distance",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d",
                                        "minDistance": "2"}}],
          "cursor": {}}),
        ("geonear_with_a_non_numeric_distance_multiplier",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d",
                                        "distanceMultiplier": "2"}}],
          "cursor": {}}),
        ("geonear_with_a_query_that_is_not_a_document",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d", "query": 5}}],
          "cursor": {}}),
        ("geonear_on_a_collection_that_does_not_exist",
         {"aggregate": "no_such_collection",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d"}}],
          "cursor": {}}),
        ("geonear_with_a_legacy_array_of_one",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [1.0], "key": "loc",
                                        "distanceField": "d"}}],
          "cursor": {}}),
        ("geonear_with_a_legacy_array_of_four",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [1.0, 2.0, 3.0, 4.0], "key": "loc",
                                        "distanceField": "d"}}],
          "cursor": {}}),
        ("geonear_with_a_legacy_object_near",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": {"x": 0.0, "y": 0.0}, "key": "loc",
                                        "distanceField": "d"}}],
          "cursor": {}}),
        ("geonear_with_a_geojson_point_that_has_no_coordinates",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": {"type": "Point"}, "key": "loc",
                                        "distanceField": "d"}}],
          "cursor": {}}),
        ("geonear_with_a_geojson_polygon_near",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": {"type": "Polygon", "coordinates":
                                        [[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0],
                                          [0.0, 0.0]]]}, "key": "loc",
                                        "distanceField": "d"}}],
          "cursor": {}}),
        ("geonear_with_a_spherical_that_is_a_number",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d", "spherical": 5}}],
          "cursor": {}}),
        ("geonear_with_a_spherical_that_is_a_string",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d",
                                        "spherical": "true"}}],
          "cursor": {}}),
        ("geonear_with_a_spherical_that_is_null",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d",
                                        "spherical": None}}],
          "cursor": {}}),
        ("geonear_with_two_unknown_arguments",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d", "zzz": 1,
                                        "aaa": 2}}],
          "cursor": {}}),
        ("geonear_with_a_unique_docs_option",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                        "distanceField": "d",
                                        "uniqueDocs": "x"}}],
          "cursor": {}}),
        ("geonear_with_a_legacy_object_near_of_three_keys",
         {"aggregate": "l2d",
          "pipeline": [{"$geoNear": {"near": {"x": 0.0, "y": 0.0, "z": 1.0},
                                        "key": "loc", "distanceField": "d"}}],
          "cursor": {}}),
    ]


def setup(client):
    """The four collections the cases read."""
    db = client[DB]
    for name in ("l2d", "s2ds", "t2d", "s2tie", "plain", "rev2d"):
        try:
            db.drop_collection(name)
        except Exception:
            pass
    db.create_collection("l2d")
    db.command({"createIndexes": "l2d",
                "indexes": [{"key": {"loc": "2d"}, "name": "g"}]})
    db["l2d"].insert_many(legacy_points())
    db.create_collection("s2ds")
    db.command({"createIndexes": "s2ds",
                "indexes": [{"key": {"loc": "2dsphere"}, "name": "g"}]})
    db["s2ds"].insert_many(geojson_points())
    db.create_collection("t2d")
    db.command({"createIndexes": "t2d",
                "indexes": [{"key": {"loc": "2d"}, "name": "g"}]})
    db["t2d"].insert_many([{"_id": p["_id"], "loc": p["legacy"]}
                            for p in tie_points()])
    db.create_collection("s2tie")
    db.command({"createIndexes": "s2tie",
                "indexes": [{"key": {"loc": "2dsphere"}, "name": "g"}]})
    db["s2tie"].insert_many([{"_id": p["_id"], "loc": p["geojson"]}
                              for p in tie_points()])
    # A collection with NO geo index at all.
    db.create_collection("plain")
    db["plain"].insert_one({"_id": 1, "loc": [0.0, 0.0]})
    # The same eight equidistant points on a 2d index, but inserted in the
    # reverse order -- to tell mongod's cell order from the insertion order.
    db.create_collection("rev2d")
    db.command({"createIndexes": "rev2d",
                "indexes": [{"key": {"loc": "2d"}, "name": "g"}]})
    db["rev2d"].insert_many([{"_id": p["_id"], "loc": p["legacy"]}
                             for p in reversed(tie_points())])


def run_case(client, body):
    """One command, as its answer text and the items it answered."""
    try:
        reply = client[DB].command(body)
        if "cursor" in reply:
            docs = reply["cursor"].get("firstBatch", [])
            items = [(d.get("_id"), d.get("d")) for d in docs]
            return ("ok %r" % (items,), items)
        return ("ok %r" % ({k: v for k, v in reply.items()
                            if k in ("n", "values", "ok")},), None)
    except OperationFailure as error:
        details = error.details
        message = (details.get("errmsg") if isinstance(details, dict)
                   else str(details))
        name = (details.get("codeName") if isinstance(details, dict) else None)
        return ("err %s %s %s" % (error.code, name, message), None)
    except Exception as error:  # noqa: BLE001 - the error IS the measurement
        return ("error %s" % (str(error)[:120],), None)


def verdict_of(mongo_text, kdb_text, mongo_items, kdb_items):
    """The comparison of the two sides.

    The ORDER of the equidistant documents is a known, documented difference
    (the index cell order against the insertion order), so it gets its own
    verdict: the same items, a different order.
    """
    if mongo_text == kdb_text:
        return "agree"
    if mongo_items is not None and kdb_items is not None:
        if sorted(mongo_items) == sorted(kdb_items):
            return "order-differs"
        return "answer-differs"
    if mongo_text.startswith("err") and kdb_text.startswith("err"):
        return "refuses-differ"
    return "one-refuses"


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
        setup(client)
    version = mongo.admin.command("buildInfo")["version"]
    fcv = mongo.admin.command({"getParameter": 1, "featureCompatibilityVersion": 1})

    lines = []
    counts = {}
    cases = build_cases()
    for title, body in cases:
        mongo_text, mongo_items = run_case(mongo, body)
        kdb_text, kdb_items = run_case(kdb, body)
        verdict = verdict_of(mongo_text, kdb_text, mongo_items, kdb_items)
        counts[verdict] = counts.get(verdict, 0) + 1
        lines.append("=== CASE %s" % title)
        lines.append("    verdict: %s" % verdict)
        lines.append("    command: %r" % (body,))
        lines.append("    mongo  : %s" % mongo_text)
        lines.append("    kdb    : %s" % kdb_text)
        lines.append("")

    header = [
        "# reference: mongod %s, featureCompatibilityVersion %s"
        % (version, fcv["featureCompatibilityVersion"]["version"]),
        "# kryptondb: port %d" % args.kryptondb_port,
        "# cases: %d" % (len(cases),),
    ]
    for verdict in sorted(counts):
        header.append("# %s: %d" % (verdict, counts[verdict]))
    header.append("")
    text = chr(10).join(lines)
    if args.out:
        os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
        with open(args.out, "w") as handle:
            handle.write(chr(10).join(header))
            handle.write(text)
            handle.write(chr(10))
        print("# raw output written to %s" % args.out)
    else:
        print(chr(10).join(header))
        print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
