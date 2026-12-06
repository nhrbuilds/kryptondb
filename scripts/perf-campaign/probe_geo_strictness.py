#!/usr/bin/env python3
"""The geo operator documents: mongod 8.3.9's refusals, measured.

Phase 4b of the 1.1.0 parity plan. The plan named three refusals -- a
standalone `$minDistance`/`$maxDistance`, a `$geoWithin`/`$geoIntersects`
with a sibling, and a misspelled option inside `$near`/`$nearSphere` -- and
asked for their exact codes and messages. The measurement adds the paths
those refusals have to hold in (find, count, distinct, `$and`, `$not`,
`$elemMatch`, aggregate), the way the numbers are rendered in a message,
and the refusals that are measured but not implemented yet.

Every case runs against both servers.

Usage:
  probe_geo_strictness.py [--mongo-port 27099] [--kryptondb-port 27199]
                          [--out <raw output file>]
"""
from __future__ import annotations

import argparse
import os
import sys

from pymongo import MongoClient
from pymongo.errors import OperationFailure

DB = "geo_strict_probe"

ORIGIN = {"type": "Point", "coordinates": [0.0, 0.0]}
POLY = {"type": "Polygon", "coordinates": [[[-1, -1], [-1, 1], [1, 1], [1, -1], [-1, -1]]]}


def build_cases():
    """The case list: (title, command body) pairs."""
    shape_with_bogus = {"loc": {"$geoWithin": POLY, "$bogus": 1}}
    cases = [
        # -- the three refusals the plan named --
        ("standalone_min_distance",
         {"find": "c", "filter": {"loc": {"$minDistance": 1}}}),
        ("standalone_max_distance",
         {"find": "c", "filter": {"loc": {"$maxDistance": 1}}}),
        ("geo_within_sibling_max_distance",
         {"find": "c", "filter": {"loc": {"$geoWithin": POLY, "$maxDistance": 200000}}}),
        ("geo_within_sibling_min_distance",
         {"find": "c", "filter": {"loc": {"$geoWithin": POLY, "$minDistance": 200000}}}),
        ("geo_intersects_sibling_max_distance",
         {"find": "c", "filter": {"loc": {"$geoIntersects": POLY, "$maxDistance": 200000}}}),
        ("misspelled_operand_option",
         {"find": "c", "filter": {"loc": {"$near": {"$geometry": ORIGIN,
                                                    "maxDistance": 1}}}}),
        # -- the paths the refusal has to hold in --
        ("geo_shape_extra_field_find",
         {"find": "c", "filter": shape_with_bogus}),
        ("geo_shape_extra_field_elem_match",
         {"find": "c", "filter": {"arr": {"$elemMatch": {"loc": shape_with_bogus}}}}),
        ("geo_shape_extra_field_not",
         {"find": "c", "filter": {"loc": {"$not": shape_with_bogus}}}),
        ("geo_shape_extra_field_and",
         {"find": "c", "filter": {"$and": [shape_with_bogus]}}),
        ("geo_shape_extra_field_count",
         {"count": "c", "query": shape_with_bogus}),
        ("geo_shape_extra_field_distinct",
         {"distinct": "c", "key": "loc", "query": shape_with_bogus}),
        ("geo_shape_extra_field_aggregate",
         {"aggregate": "c", "pipeline": [{"$match": shape_with_bogus}], "cursor": {}}),
        # -- the way a number is rendered in a message --
        ("bound_rendered_as_int",
         {"find": "c", "filter": {"loc": {"$near": {"$geometry": ORIGIN},
                                         "$maxDistance": 1000}}}),
        ("bound_rendered_as_double",
         {"find": "c", "filter": {"loc": {"$near": {"$geometry": ORIGIN},
                                         "$maxDistance": 1.0}}}),
        ("bound_rendered_as_exponent",
         {"find": "c", "filter": {"loc": {"$near": {"$geometry": ORIGIN},
                                         "$maxDistance": 1e20}}}),
        # -- the operand's own shape --
        ("operand_a_number",
         {"find": "c", "filter": {"loc": {"$near": 5}}}),
        ("operand_a_one_element_array",
         {"find": "c", "filter": {"loc": {"$near": [1.0]}}}),
        ("operand_a_three_element_array",
         {"find": "c", "filter": {"loc": {"$near": [1.0, 2.0, 3.0]}}}),
        ("operand_an_empty_document",
         {"find": "c", "filter": {"loc": {"$near": {}}}}),
        ("operand_a_document_of_foo",
         {"find": "c", "filter": {"loc": {"$near": {"foo": 1}}}}),
        # -- the contexts mongod refuses --
        ("natural_sort_with_near",
         {"find": "c", "filter": {"loc": {"$near": [0.0, 0.0]}},
          "sort": {"$natural": 1}}),
        ("natural_sort_with_near_sphere",
         {"find": "c", "filter": {"loc": {"$nearSphere": [0.0, 0.0]}},
          "sort": {"$natural": 1}}),
        ("near_in_an_aggregation_match",
         {"aggregate": "c", "pipeline": [{"$match": {"loc": {"$near": [0.0, 0.0]}}}],
          "cursor": {}}),
    ]
    return cases


def setup(client):
    """A fresh collection with a 2d index and the points."""
    db = client[DB]
    try:
        db.drop_collection("c")
    except Exception:
        pass
    db.create_collection("c")
    db.command({"createIndexes": "c",
                "indexes": [{"key": {"loc": "2d"}, "name": "g"}]})
    db["c"].insert_many([
        {"_id": 1, "loc": [0.0, 0.0], "arr": [{"loc": [0.0, 0.0]}]},
        {"_id": 2, "loc": [1.0, 0.0], "arr": [{"loc": [1.0, 0.0]}]},
    ])


def run_case(client, body):
    """One command, as its answer text."""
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
        return "err %s %s" % (error.code, message)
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
    for title, body in cases:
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
