#!/usr/bin/env python3
"""The compatibility surface: what KryptonDB answers, against mongod 8.3.9.

WHAT THIS PROBES. KryptonDB is a MongoDB-compatible server that implements
a SUBSET of MongoDB. "Which subset" is answered here by probing, never by
reading a list out of the source:

  1. the COMMAND surface — both servers' listCommands, diffed;
  2. the AGGREGATION STAGE surface — every stage sent to both, with a
     VALID payload, so a stage that both servers implement is not mistaken
     for one that is missing;
  3. the QUERY OPERATOR surface — every operator sent to both;
  4. the INDEX OPTIONS — every option sent to both;
  5. the BSON TYPES — every type inserted and read back;
  6. the CONCERNS and command OPTIONS — read options on find, write
     concerns on insert, each against the command it belongs to;
  7. the FEATURES that carry their own semantics — transactions, change
     streams, time series, views, capped collections, validators;
  8. the GEO semantics — the same geo queries run against both servers and
     the RESULT SETS compared, because "accepted" is not "the same answer".

Every answer is a MEASUREMENT of the two live servers, so the record it
feeds can be re-checked at any time.

Usage:
  probe_compat_surface.py [--mongo-port 27099] [--kryptondb-port 27199]
"""
from __future__ import annotations

import argparse
import sys

sys.path.insert(0, __file__.rsplit("/", 1)[0])

from pymongo import MongoClient  # noqa: E402
from bson import (  # noqa: E402
    Binary,
    Code,
    DBRef,
    Decimal128,
    Int64,
    MaxKey,
    MinKey,
    ObjectId,
    Regex,
    Timestamp,
)

STAGES = [
    ("$match", {"$match": {"a": 1}}),
    ("$project", {"$project": {"a": 1}}),
    ("$group", {"$group": {"_id": None, "n": {"$sum": 1}}}),
    ("$sort", {"$sort": {"a": 1}}),
    ("$limit", {"$limit": 1}),
    ("$skip", {"$skip": 0}),
    ("$count", {"$count": "n"}),
    ("$unwind", {"$unwind": "$arr"}),
    ("$addFields", {"$addFields": {"b": 1}}),
    ("$set", {"$set": {"b": 1}}),
    ("$unset", {"$unset": "a"}),
    ("$facet", {"$facet": {"x": [{"$limit": 1}]}}),
    ("$bucket", {"$bucket": {"groupBy": "$a", "boundaries": [0, 10], "default": "o"}}),
    ("$bucketAuto", {"$bucketAuto": {"groupBy": "$a", "buckets": 2}}),
    ("$sample", {"$sample": {"size": 1}}),
    ("$sortByCount", {"$sortByCount": "$a"}),
    ("$replaceRoot", {"$replaceRoot": {"newRoot": "$doc"}}),
    ("$replaceWith", {"$replaceWith": "$doc"}),
    ("$redact", {"$redact": {"$cond": [{"$eq": ["$$ROOT.a", 1]}, "$$KEEP", "$$REMOVE"]}}),
    ("$densify", {"$densify": {"field": "a", "range": {"step": 1, "bounds": [0, 3]}}}),
    ("$fill", {"$fill": {"output": {"b": {"$literal": 1}}}}),
    ("$documents", {"$documents": [{"a": 1}]}),
    ("$unionWith", {"$unionWith": "c2"}),
    ("$lookup", {"$lookup": {"from": "c2", "localField": "a", "foreignField": "a", "as": "z"}}),
    ("$graphLookup", {"$graphLookup": {"from": "c2", "startWith": "$a", "connectFromField": "a",
                                      "connectToField": "a", "as": "z"}}),
    ("$geoNear", {"$geoNear": {"near": [0, 0], "key": "loc", "spherical": True}}),
    ("$out", {"$out": "out_coll"}),
    ("$merge", {"$merge": {"into": "m_coll"}}),
    ("$setWindowFields", {"$setWindowFields": {"partitionBy": "$a", "sortBy": {"a": 1},
                                                "output": {"o": {"$sum": 1}}}}),
    ("$currentOp", {"$currentOp": {}}),
    ("$indexStats", {"$indexStats": {}}),
    ("$collStats", {"$collStats": {"latencyStats": {}}}),
    ("$planCacheStats", {"$planCacheStats": {}}),
    ("$queryStats", {"$queryStats": {}}),
    ("$listSampledQueries", {"$listSampledQueries": {}}),
    ("$listSessions", {"$listSessions": {}}),
    ("$listLocalSessions", {"$listLocalSessions": {}}),
    ("$rankFusion", {"$rankFusion": {"input": {"a": []}, "score": {"a": 1}}}),
    ("$scoreFusion", {"$scoreFusion": {"input": {"a": []}}}),
    ("$changeStream", {"$changeStream": {}}),
]

OPERATORS = [
    ("$eq", 1), ("$ne", 1), ("$lt", 1), ("$lte", 1), ("$gt", 1), ("$gte", 1),
    ("$in", [1]), ("$nin", [1]), ("$all", [1]), ("$exists", True), ("$type", "int"),
    ("$regex", "^a"), ("$mod", [2, 0]), ("$not", {"$eq": 1}),
    ("$and", [{"a": 1}]), ("$nor", [{"a": 1}]), ("$or", [{"a": 1}]),
    ("$size", 1), ("$elemMatch", {"a": 1}), ("$bitsAllSet", 1), ("$bitsAnySet", 1),
    ("$bitsAllClear", 1), ("$expr", {"$eq": ["$a", 1]}), ("$comment", "x"),
    ("$text", {"$search": "a"}), ("$jsonSchema", {"type": "object"}),
    ("$where", "this.a == 1"), ("$sampleRate", 0.5), ("$sharded", True),
    ("$near", [0, 0]), ("$nearSphere", [0, 0]),
    ("$geoWithin", {"$geometry": {"type": "Polygon", "coordinates": [[[-1, -1], [-1, 1], [1, 1], [1, -1], [-1, -1]]]}}),
    ("$geoIntersects", {"$geometry": {"type": "Polygon", "coordinates": [[[-1, -1], [-1, 1], [1, 1], [1, -1], [-1, -1]]]}}),
    ("$minDistance", 1), ("$maxDistance", 2), ("$collation", {"locale": "en"}),
]

INDEX_OPTIONS = [
    ("plain", {"a": 1}, {}),
    ("unique", {"a": 1}, {"unique": True}),
    ("sparse", {"a": 1}, {"sparse": True}),
    ("partialFilterExpression", {"a": 1}, {"partialFilterExpression": {"b": {"$gt": 1}}}),
    ("expireAfterSeconds", {"t": 1}, {"expireAfterSeconds": 60}),
    ("collation", {"a": 1}, {"collation": {"locale": "en", "strength": 3}}),
    ("hashed", {"a": "hashed"}, {}),
    ("text", {"a": "text"}, {}),
    ("2d", {"loc2": "2d"}, {}),
    ("2dsphere", {"loc": "2dsphere"}, {}),
    ("wildcard", {"a.$**": 1}, {}),
    ("hidden", {"a": 1}, {"hidden": True}),
    ("storageEngine", {"a": 1}, {"storageEngine": {"wiredTiger": {"configString": "x=1"}}}),
    ("background", {"a": 1}, {"background": True}),
    ("bucketSize", {"a": 1}, {"bucketSize": 100}),
    ("min/max", {"a": 1}, {"min": 1, "max": 10}),
    ("bits", {"a": 1}, {"bits": 1}),
    ("default_language", {"a": "text"}, {"default_language": "english"}),
    ("weights", {"a": "text"}, {"weights": {"a": 5}}),
]

TYPES = [
    ("int32", 1), ("int64", Int64(2)), ("double", 1.5), ("decimal128", Decimal128("1.5")),
    ("string", "s"), ("bool", True), ("null", None), ("date", 1700000000000),
    ("timestamp", Timestamp(1, 1)), ("oid", ObjectId()), ("regex", Regex("^a", "i")),
    ("code", Code("function(){}")), ("binary", Binary(b"x", 0)), ("minKey", MinKey()),
    ("maxKey", MaxKey()), ("dbref", DBRef("c", 1)), ("array", [1, 2]),
    ("document", {"x": 1}),
]

# Read-side options belong on find; write-side ones on insert.
READ_OPTIONS = [
    ("readConcern local", {"readConcern": {"level": "local"}}),
    ("readConcern majority", {"readConcern": {"level": "majority"}}),
    ("readConcern snapshot", {"readConcern": {"level": "snapshot"}}),
    ("readPreference primary", {"readPreference": "primary"}),
    ("readPreference secondary", {"readPreference": "secondary"}),
    ("maxTimeMS", {"maxTimeMS": 1000}),
    ("allowDiskUse", {"allowDiskUse": True}),
    ("hint (bad)", {"hint": {"nope": 1}}),
    ("hint (good)", {"hint": {"a": 1}}),
    ("comment", {"comment": "x"}),
    ("batchSize", {"batchSize": 1}),
]

WRITE_OPTIONS = [
    ("writeConcern w=1", {"writeConcern": {"w": 1}}),
    ("writeConcern w=majority", {"writeConcern": {"w": "majority"}}),
    ("writeConcern w=0", {"writeConcern": {"w": 0}}),
    ("writeConcern j=true", {"writeConcern": {"w": 1, "j": True}}),
    ("writeConcern wtimeout", {"writeConcern": {"w": 1, "wtimeout": 1000}}),
    ("bypassDocumentValidation", {"bypassDocumentValidation": True}),
]

# The same geo query against both servers; the RESULT SETS are compared.
POLY = [[[-1, -1], [-1, 1], [1, 1], [1, -1], [-1, -1]]]

GEO_QUERIES = [
    ("$geoWithin polygon", {"loc": {"$geoWithin": {"$geometry": {
        "type": "Polygon", "coordinates": POLY}}}}),
    ("$geoIntersects polygon", {"loc": {"$geoIntersects": {"$geometry": {
        "type": "Polygon", "coordinates": POLY}}}}),
    ("$nearSphere + $maxDistance", {"loc": {"$nearSphere": {"$geometry": {
        "type": "Point", "coordinates": [0, 0]}, "$maxDistance": 200000}}}),
    ("$near + $maxDistance", {"loc": {"$near": [0, 0], "$maxDistance": 200000}}),
    ("$geoWithin + $maxDistance", {"loc": {"$geoWithin": {"$geometry": {
        "type": "Polygon", "coordinates": POLY}}, "$maxDistance": 200000}}),
    ("$geoWithin + $minDistance", {"loc": {"$geoWithin": {"$geometry": {
        "type": "Polygon", "coordinates": POLY}}, "$minDistance": 200000}}),
    ("$nearSphere + maxDistance (no $)", {"loc": {"$nearSphere": {"$geometry": {
        "type": "Point", "coordinates": [0, 0]}, "maxDistance": 200000}}}),
]

GEO_DOCS = [
    {"_id": "origin", "loc": {"type": "Point", "coordinates": [0.0, 0.0]}},
    {"_id": "near", "loc": {"type": "Point", "coordinates": [0.5, 0.5]}},
    {"_id": "far", "loc": {"type": "Point", "coordinates": [30.0, 30.0]}},
    {"_id": "south", "loc": {"type": "Point", "coordinates": [0.0, -0.5]}},
    {"_id": "west", "loc": {"type": "Point", "coordinates": [-0.5, 0.0]}},
]

REFUSED_MARKERS = ("unknown", "not supported", "unsupported", "invalid",
                   "failed", "must be", "only supported", "requires",
                   "not valid", "does not exist", "not found",
                   "unrecognized", "wrong type", "is missing")


def verdict(exc: Exception) -> str:
    """'refused' for the answers that mean 'not supported'."""
    low = str(exc).lower()
    if any(k in low for k in REFUSED_MARKERS):
        return "refused"
    return "other-error"


def short(exc: Exception) -> str:
    return str(exc).split(", full error:")[0][:110]


def probe_stages(db):
    out = {}
    for name, stage in STAGES:
        try:
            # The COMMAND, not the cursor: a $changeStream cursor would block.
            db.command({"aggregate": "c", "pipeline": [stage], "cursor": {}})
            out[name] = "accepted"
        except Exception as exc:  # noqa: BLE001 - the error IS the measurement
            out[name] = verdict(exc)
    return out


def probe_operators(db):
    out = {}
    for name, operand in OPERATORS:
        try:
            if name in ("$and", "$nor", "$or"):
                filt = {name: operand}
            elif name == "$not":
                filt = {"a": operand}
            elif name == "$regex":
                filt = {"b": {name: operand}}
            elif name in ("$text", "$jsonSchema", "$expr", "$where"):
                filt = {name: operand}
            elif name in ("$near", "$nearSphere", "$geoWithin", "$geoIntersects",
                          "$minDistance", "$maxDistance"):
                filt = {"loc": {name: operand}}
            elif name == "$collation":
                filt = {"b": {"$eq": "x"}, name: operand}
            else:
                filt = {"a": {name: operand}}
            db.command({"find": "c", "filter": filt, "limit": 1})
            out[name] = "accepted"
        except Exception as exc:  # noqa: BLE001
            out[name] = verdict(exc)
    return out


def probe_index_options(db):
    out = {}
    for name, keys, opts in INDEX_OPTIONS:
        db["idx"].drop()
        try:
            db["idx"].create_index(keys, **opts)
            out[name] = "accepted"
        except Exception as exc:  # noqa: BLE001
            out[name] = verdict(exc)
    return out


def probe_types(db):
    out = {}
    db["types"].drop()
    for name, value in TYPES:
        try:
            db["types"].insert_one({"_id": name, "v": value})
            got = db["types"].find_one({"_id": name})
            out[name] = "round-trip" if got is not None and got["v"] == value else (
                "changed" if got is not None else "lost")
        except Exception as exc:  # noqa: BLE001
            out[name] = "refused: " + short(exc)
    return out


def probe_read_options(db):
    out = {}
    for name, opts in READ_OPTIONS:
        try:
            db.command({"find": "c", "filter": {}, "limit": 1, **opts})
            out[name] = "accepted"
        except Exception as exc:  # noqa: BLE001
            out[name] = verdict(exc)
    return out


def probe_write_options(db):
    out = {}
    for name, opts in WRITE_OPTIONS:
        try:
            db.command({"insert": "cons", "documents": [{"a": 1}], **opts})
            out[name] = "accepted"
        except Exception as exc:  # noqa: BLE001
            out[name] = verdict(exc)
    return out


def probe_geo_semantics(db):
    """The RESULT SET of each geo query, so 'accepted' can be compared with
    'the same answer'."""
    out = {}
    for name, filt in GEO_QUERIES:
        try:
            ids = sorted(d["_id"] for d in db["geo"].find(filt))
            out[name] = ("rows=" + ",".join(ids)) if ids else "rows=<none>"
        except Exception as exc:  # noqa: BLE001
            out[name] = verdict(exc) + ": " + short(exc)
    return out


def probe_features(client):
    db = client["compat_features"]
    out = {}
    # Drop every collection this probe creates: a leftover "already exists" from a
    # previous run is an artifact of the run order, not a compatibility answer.
    for name in ("t", "cs", "ts", "v", "cap", "val", "cm"):
        db[name].drop()
    # A namespace that exists on BOTH servers, so collMod is measured on the
    # same input rather than on "ns does not exist" from one of them.
    db["cm"].insert_one({"a": 1})
    try:
        with client.start_session() as sess:
            with sess.start_transaction():
                db["t"].insert_one({"a": 1}, session=sess)
                db["t"].insert_one({"a": 2}, session=sess)
        out["multi-doc transaction"] = "works"
    except Exception as exc:  # noqa: BLE001
        out["multi-doc transaction"] = "refused: " + short(exc)
    try:
        with db["cs"].watch() as stream:
            db["cs"].insert_one({"a": 1})
            out["change stream"] = "works: " + str(next(stream).get("operationType"))
    except Exception as exc:  # noqa: BLE001
        out["change stream"] = "refused: " + short(exc)
    for name, fn in (
        ("time-series collection", lambda: db.create_collection(
            "ts", timeseries={"timeField": "t", "metaField": "m", "granularity": "seconds"})),
        ("view", lambda: db.create_collection(
            "v", viewOn="cs", pipeline=[{"$match": {"a": 1}}])),
        ("capped collection", lambda: db.create_collection("cap", capped=True, size=10000)),
    ):
        try:
            fn()
            out[name] = "works"
        except Exception as exc:  # noqa: BLE001
            out[name] = "refused: " + short(exc)
    try:
        db.create_collection("val", validator={"$jsonSchema": {"required": ["a"]}})
        db["val"].insert_one({"a": 1})
        try:
            db["val"].insert_one({"b": 2})
            out["collection validator"] = "accepted a bad document"
        except Exception:  # noqa: BLE001
            out["collection validator"] = "works (bad document refused)"
    except Exception as exc:  # noqa: BLE001
        out["collection validator"] = "refused: " + short(exc)
    try:
        db.command({"collMod": "cm", "validator": {"$jsonSchema": {"required": ["z"]}}})
        out["collMod validator"] = "works"
    except Exception as exc:  # noqa: BLE001
        out["collMod validator"] = "refused: " + short(exc)
    try:
        db.command({"collMod": "no_such_ns", "validator": {"$jsonSchema": {"required": ["z"]}}})
        out["collMod on a missing ns"] = "accepted"
    except Exception as exc:  # noqa: BLE001
        out["collMod on a missing ns"] = "refused: " + short(exc)
    try:
        info = db.command({"listCollections": 1})
        names = [c["name"] for c in info["cursor"]["firstBatch"]]
        out["listCollections"] = "works: " + ",".join(sorted(names)[:6])
    except Exception as exc:  # noqa: BLE001
        out["listCollections"] = "refused: " + short(exc)
    return out


def command_sets(client):
    reply = client.admin.command({"listCommands": 1})
    commands = reply["commands"]
    return set(commands.keys()) if isinstance(commands, dict) else {c["name"] for c in commands}


def seed(client):
    """The same data on both servers, with the indexes the probes need."""
    db = client["compat"]
    for name in ("c", "c2", "geo", "idx", "types", "cons", "out_coll", "m_coll"):
        db[name].drop()
    db["c"].insert_many([{"_id": i, "a": i, "b": "x" * 10, "arr": [i],
                          "doc": {"a": i},
                          "loc": {"type": "Point", "coordinates": [float(i % 3), 0.0]}}
                         for i in range(10)])
    db["c2"].insert_many([{"_id": i, "a": i} for i in range(10)])
    db["geo"].insert_many(GEO_DOCS)
    db["geo"].create_index([("loc", "2dsphere")])
    db["c"].create_index([("a", 1)])
    db["c"].create_index([("loc", "2dsphere")])


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo-port", type=int, default=27099)
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    args = ap.parse_args()

    mongo = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.mongo_port,
                        serverSelectionTimeoutMS=8000, socketTimeoutMS=15000)
    kdb = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.kryptondb_port,
                      serverSelectionTimeoutMS=8000, socketTimeoutMS=15000)
    seed(mongo)
    seed(kdb)

    cm, ck = command_sets(mongo), command_sets(kdb)
    print("=== COMMANDS mongod=%d kryptondb=%d" % (len(cm), len(ck)))
    print("  missing in kryptondb:", " ".join(sorted(cm - ck)))
    print("  kryptondb only:", " ".join(sorted(ck - cm)))

    for title, fn in (("STAGES", probe_stages), ("OPERATORS", probe_operators),
                      ("INDEX OPTIONS", probe_index_options), ("BSON TYPES", probe_types),
                      ("READ OPTIONS", probe_read_options),
                      ("WRITE OPTIONS", probe_write_options),
                      ("GEO SEMANTICS", probe_geo_semantics)):
        a, b = fn(mongo["compat"]), fn(kdb["compat"])
        print("=== " + title)
        for key in a:
            same = "" if a[key] == b.get(key) else "   <-- DIFFERS"
            print("  %-26s mongod=%-30s kryptondb=%-30s%s" % (key, a[key], b.get(key, "-"), same))

    fa, fb = probe_features(mongo), probe_features(kdb)
    print("=== FEATURES")
    for key in fa:
        same = "" if fa[key] == fb.get(key) else "   <-- DIFFERS"
        print("  %-26s mongod=%-40s kryptondb=%-40s%s" % (key, fa[key], fb.get(key, "-"), same))

    mongo.close()
    kdb.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
