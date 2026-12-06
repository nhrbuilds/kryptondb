#!/usr/bin/env python3
"""The `$near` open items: mongod 8.3.9's answers, measured.

Phase 4b/4c of the 1.1.0 parity plan. The geo strictness record measured six
cases KryptonDB did not yet answer like mongod. This probe measures them in
full -- with mongod's codeName, which the strictness record did not carry --
and widens them: the operand's own shape, the unknown sibling beside
`$near`, the `$natural` sort order, and the `$near` inside an aggregation
`$match`.

Every case runs against both servers.

Usage:
  probe_geo_near_open.py [--mongo-port 27099] [--kryptondb-port 27199]
                          [--out <raw output file>]
"""
from __future__ import annotations

import argparse
import os
import sys

from pymongo import MongoClient
from pymongo.errors import OperationFailure

DB = "geo_near_open_probe"

ORIGIN = {"type": "Point", "coordinates": [0.0, 0.0]}
POLY = {"type": "Polygon", "coordinates": [[[-1, -1], [-1, 1], [1, 1], [1, -1], [-1, -1]]]}
LINE = {"type": "LineString", "coordinates": [[0.0, 0.0], [1.0, 1.0]]}


def build_cases():
    """The case list: (title, collection, command body) triples."""
    legacy = "t2d"
    sphere = "s2ds"
    cases = [
        # -- the operand's own shape --
        ("operand_a_number", legacy, {"find": legacy, "filter": {"loc": {"$near": 5}}}),
        ("operand_a_number_near_sphere", legacy,
         {"find": legacy, "filter": {"loc": {"$nearSphere": 5}}}),
        ("operand_a_string", legacy, {"find": legacy, "filter": {"loc": {"$near": "abc"}}}),
        ("operand_a_null", legacy, {"find": legacy, "filter": {"loc": {"$near": None}}}),
        ("operand_a_bool", legacy, {"find": legacy, "filter": {"loc": {"$near": True}}}),
        ("operand_an_empty_array", legacy, {"find": legacy, "filter": {"loc": {"$near": []}}}),
        ("operand_a_one_element_array", legacy, {"find": legacy, "filter": {"loc": {"$near": [1.0]}}}),
        ("operand_a_two_element_array", legacy, {"find": legacy, "filter": {"loc": {"$near": [1.0, 2.0]}}}),
        ("operand_a_three_element_array", legacy, {"find": legacy, "filter": {"loc": {"$near": [1.0, 2.0, 3.0]}}}),
        ("operand_a_four_element_array", legacy, {"find": legacy, "filter": {"loc": {"$near": [1.0, 2.0, 3.0, 4.0]}}}),
        ("operand_an_array_of_strings", legacy, {"find": legacy, "filter": {"loc": {"$near": ["a", "b"]}}}),
        ("operand_a_third_element_string", legacy, {"find": legacy, "filter": {"loc": {"$near": [1.0, 2.0, "x"]}}}),
        ("operand_a_bare_polygon", sphere, {"find": sphere, "filter": {"loc": {"$near": POLY}}}),
        ("operand_a_bare_point", sphere,
         {"find": sphere, "filter": {"loc": {"$near": ORIGIN}}}),
        ("operand_a_bare_document_of_foo", sphere, {"find": sphere, "filter": {"loc": {"$near": {"foo": 1}}}}),
        ("operand_a_bare_point_without_coordinates", sphere,
         {"find": sphere, "filter": {"loc": {"$near": {"type": "Point"}}}}),
        ("operand_a_bare_document_with_coordinates_only", sphere,
         {"find": sphere, "filter": {"loc": {"$near": {"coordinates": [0.0, 0.0]}}}}),
        ("operand_a_geometry_polygon", sphere,
         {"find": sphere, "filter": {"loc": {"$near": {"$geometry": POLY}}}}),
        ("operand_a_geometry_line_string", sphere,
         {"find": sphere, "filter": {"loc": {"$near": {"$geometry": LINE}}}}),
        ("operand_a_geometry_number", sphere,
         {"find": sphere, "filter": {"loc": {"$near": {"$geometry": 5}}}}),
        ("operand_a_geometry_empty_document", sphere,
         {"find": sphere, "filter": {"loc": {"$near": {"$geometry": {}}}}}),
        ("operand_a_geometry_with_coordinates_only", sphere,
         {"find": sphere, "filter": {"loc": {"$near": {"$geometry": {"coordinates": [0.0, 0.0]}}}}}),
        ("operand_a_geometry_polygon_and_a_misspelled_key", sphere,
         {"find": sphere, "filter": {"loc": {"$near": {"$geometry": POLY, "foo": 1}}}}),
        ("operand_a_geometry_point_with_an_extra_key", sphere,
         {"find": sphere, "filter": {"loc": {"$near": {"$geometry": ORIGIN, "foo": 1}}}}),
        ("operand_a_geometry_point_with_four_coordinates", sphere,
         {"find": sphere,
          "filter": {"loc": {"$near": {"$geometry": {"type": "Point",
                                                        "coordinates": [0.0, 0.0, 1.0, 2.0]}}}}}),
        # -- the unknown sibling beside `$near` (mongod 34413) --
        ("near_unknown_sibling_find", legacy,
         {"find": legacy, "filter": {"loc": {"$near": [0.0, 0.0], "zzUnknown": 1}}}),
        ("near_unknown_sibling_count", legacy,
         {"count": legacy, "query": {"loc": {"$near": [0.0, 0.0], "zzUnknown": 1}}}),
        ("near_unknown_sibling_distinct", legacy,
         {"distinct": legacy, "key": "loc",
          "query": {"loc": {"$near": [0.0, 0.0], "zzUnknown": 1}}}),
        ("near_unknown_sibling_aggregate", legacy,
         {"aggregate": legacy,
          "pipeline": [{"$match": {"loc": {"$near": [0.0, 0.0], "zzUnknown": 1}}}],
          "cursor": {}}),
        ("near_unknown_sibling_elem_match", legacy,
         {"find": legacy,
          "filter": {"arr": {"$elemMatch": {"loc": {"$near": [0.0, 0.0], "zzUnknown": 1}}}}}),
        ("near_unknown_sibling_and", legacy,
         {"find": legacy,
          "filter": {"$and": [{"loc": {"$near": [0.0, 0.0], "zzUnknown": 1}}]}}),
        ("near_sphere_unknown_sibling_find", legacy,
         {"find": legacy, "filter": {"loc": {"$nearSphere": [0.0, 0.0], "zzUnknown": 1}}}),
        # -- `$natural` with the near family --
        ("natural_sort_with_near", legacy,
         {"find": legacy, "filter": {"loc": {"$near": [0.0, 0.0]}}, "sort": {"$natural": 1}}),
        ("natural_sort_descending_with_near", legacy,
         {"find": legacy, "filter": {"loc": {"$near": [0.0, 0.0]}}, "sort": {"$natural": -1}}),
        ("natural_sort_with_near_sphere", legacy,
         {"find": legacy, "filter": {"loc": {"$nearSphere": [0.0, 0.0]}},
          "sort": {"$natural": 1}}),
        ("natural_sort_with_near_and_a_limit", legacy,
         {"find": legacy, "filter": {"loc": {"$near": [0.0, 0.0]}},
          "sort": {"$natural": 1}, "limit": 1}),
        ("natural_sort_without_near", legacy,
         {"find": legacy, "filter": {"loc": [0.0, 0.0]}, "sort": {"$natural": 1}}),
        ("natural_sort_with_near_in_an_and", legacy,
         {"find": legacy, "filter": {"$and": [{"loc": {"$near": [0.0, 0.0]}}]},
          "sort": {"$natural": 1}}),
        ("natural_sort_with_an_elem_match", legacy,
         {"find": legacy,
          "filter": {"arr": {"$elemMatch": {"loc": {"$near": [0.0, 0.0]}}}},
          "sort": {"$natural": 1}}),
        ("natural_sort_with_a_nested_field", legacy,
         {"find": legacy, "filter": {"a": {"b": {"$near": [0.0, 0.0]}}},
          "sort": {"$natural": 1}}),
        ("natural_sort_with_near_without_a_geo_index", "noidx",
         {"find": "noidx", "filter": {"loc": {"$near": [0.0, 0.0]}},
          "sort": {"$natural": 1}}),
        ("find_and_modify_with_a_natural_sort", legacy,
         {"findAndModify": legacy, "query": {"loc": {"$near": [0.0, 0.0]}},
          "sort": {"$natural": 1}, "update": {"$set": {"x": 2}}}),
        ("match_with_a_nested_field", legacy,
         {"aggregate": legacy,
          "pipeline": [{"$match": {"a": {"b": {"$near": [0.0, 0.0]}}}}],
          "cursor": {}}),
        # -- `$near` inside an aggregation `$match` --
        ("near_in_an_aggregation_match", legacy,
         {"aggregate": legacy, "pipeline": [{"$match": {"loc": {"$near": [0.0, 0.0]}}}],
          "cursor": {}}),
        ("near_sphere_in_an_aggregation_match", legacy,
         {"aggregate": legacy,
          "pipeline": [{"$match": {"loc": {"$nearSphere": [0.0, 0.0]}}}], "cursor": {}}),
        ("near_in_an_aggregation_match_after_a_stage", legacy,
         {"aggregate": legacy,
          "pipeline": [{"$limit": 5}, {"$match": {"loc": {"$near": [0.0, 0.0]}}}],
          "cursor": {}}),
        ("near_in_an_and_match", legacy,
         {"aggregate": legacy,
          "pipeline": [{"$match": {"$and": [{"loc": {"$near": [0.0, 0.0]}}]}}],
          "cursor": {}}),
        ("geo_near_in_an_aggregation_match", legacy,
         {"aggregate": legacy,
          "pipeline": [{"$match": {"loc": {"$geoNear": {"near": [0.0, 0.0],
                                                          "key": "loc",
                                                          "distanceField": "d"}}}}],
          "cursor": {}}),
        ("near_in_a_facet_match", legacy,
         {"aggregate": legacy,
          "pipeline": [{"$facet": {"a": [{"$match": {"loc": {"$near": [0.0, 0.0]}}}]}}],
          "cursor": {}}),
        ("near_in_a_lookup_pipeline", legacy,
         {"aggregate": legacy,
          "pipeline": [{"$lookup": {"from": "t2d", "localField": "loc",
                                     "foreignField": "loc", "as": "x",
                                     "pipeline": [{"$match": {"loc": {"$near": [0.0, 0.0]}}}]}}],
          "cursor": {}}),
        ("near_in_a_union_with_pipeline", legacy,
         {"aggregate": legacy,
          "pipeline": [{"$unionWith": {"coll": "t2d",
                                        "pipeline": [{"$match": {"loc": {"$near": [0.0, 0.0]}}}]}}],
          "cursor": {}}),
        ("geo_within_in_an_aggregation_match", legacy,
         {"aggregate": legacy,
          "pipeline": [{"$match": {"loc": {"$geoWithin": {"$box": [[0.0, 0.0], [2.0, 2.0]]}}}}],
          "cursor": {}}),
        ("count_with_a_near_query", legacy,
         {"count": legacy, "query": {"loc": {"$near": [0.0, 0.0]}}}),
        ("distinct_with_a_near_query", legacy,
         {"distinct": legacy, "key": "loc", "query": {"loc": {"$near": [0.0, 0.0]}}}),
    ]
    return cases


def setup(client):
    """A fresh 2d collection and a fresh 2dsphere one, with points."""
    db = client[DB]
    for name in ("t2d", "s2ds"):
        try:
            db.drop_collection(name)
        except Exception:
            pass
    db.create_collection("t2d")
    db.command({"createIndexes": "t2d", "indexes": [{"key": {"loc": "2d"}, "name": "g"}]})
    db["t2d"].insert_many([
        {"_id": 1, "loc": [0.0, 0.0], "arr": [{"loc": [0.0, 0.0]}]},
        {"_id": 2, "loc": [1.0, 0.0], "arr": [{"loc": [1.0, 0.0]}]},
    ])
    try:
        db.drop_collection("noidx")
    except Exception:
        pass
    db.create_collection("noidx")
    db["noidx"].insert_many([
        {"_id": 1, "loc": [0.0, 0.0], "arr": [{"loc": [0.0, 0.0]}]},
        {"_id": 2, "loc": [1.0, 0.0], "arr": [{"loc": [1.0, 0.0]}]},
    ])
    db.create_collection("s2ds")
    db.command({"createIndexes": "s2ds", "indexes": [{"key": {"loc": "2dsphere"}, "name": "g"}]})
    db["s2ds"].insert_many([
        {"_id": 1, "loc": {"type": "Point", "coordinates": [0.0, 0.0]}},
        {"_id": 2, "loc": {"type": "Point", "coordinates": [1.0, 0.0]}},
    ])


def run_case(client, body):
    """One command, as its answer text (code, codeName and message)."""
    try:
        reply = client[DB].command(body)
        if "cursor" in reply:
            ids = [doc.get("_id") for doc in reply["cursor"].get("firstBatch", [])]
            return "ok %r" % (ids,)
        return "ok %r" % ({k: v for k, v in reply.items()
                           if k in ("n", "values", "ok")},)
    except OperationFailure as error:
        details = error.details
        message = (details.get("errmsg") if isinstance(details, dict)
                   else str(details))
        name = (details.get("codeName") if isinstance(details, dict) else None)
        return "err %s %s %s" % (error.code, name, message)
    except Exception as error:  # noqa: BLE001 - the error IS the measurement
        return "error %s" % (str(error)[:120],)


def verdict_of(mongo_text, kdb_text):
    """The comparison of the two sides."""
    if mongo_text == kdb_text:
        return "agree"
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
    for title, _collection, body in cases:
        mongo_text = run_case(mongo, body)
        kdb_text = run_case(kdb, body)
        verdict = verdict_of(mongo_text, kdb_text)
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
