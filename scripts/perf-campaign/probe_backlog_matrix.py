#!/usr/bin/env python3
"""The backlog re-measurement: values and BSON types, not just acceptance.

Phase 1b of the 1.1.0 parity plan. The 2026-12-06 compatibility audit
compares ACCEPTANCE and error text; the repository's written backlog is
dominated by RESULT-VALUE and BSON-TYPE divergences that the audit
structurally cannot see. This probe measures both, item by item, against
the two live servers.

For every case it runs the identical request against mongod 8.3.9 and the
KryptonDB release binary and compares:

  * the resulting DOCUMENTS, value by value, and
  * the BSON TYPE of every value (int32 vs int64 vs double vs document),

plus the error code, codeName and message when one side refuses.

Every row in the output carries its reference version.

Usage:
  probe_backlog_matrix.py [--mongo-port 27099] [--kryptondb-port 27199]
"""
from __future__ import annotations

import argparse
import bson
import datetime
import sys

from bson import Decimal128, Int64, ObjectId, Timestamp
from pymongo import MongoClient

DB = "sm_backlog"


# --------------------------------------------------------------------------
# The type of every value, the way BSON sees it.
# --------------------------------------------------------------------------

def bson_type(value):
    if isinstance(value, bool):
        return "bool"
    if isinstance(value, int):
        return "int32"
    if isinstance(value, Int64):
        return "int64"
    if isinstance(value, float):
        return "double"
    if isinstance(value, Decimal128):
        return "decimal128"
    if isinstance(value, str):
        return "string"
    if isinstance(value, dict):
        return "document"
    if isinstance(value, list):
        return "array"
    if isinstance(value, ObjectId):
        return "objectId"
    if isinstance(value, Timestamp):
        return "timestamp"
    if isinstance(value, bytes):
        return "binData"
    if value is None:
        return "null"
    if isinstance(value, bson.Regex):
        return "regex"
    if isinstance(value, bson.Code):
        return "javascript"
    return type(value).__name__


def flatten(value, path="$", out=None):
    """Every scalar in a document, with its path and its BSON type."""
    if out is None:
        out = []
    if isinstance(value, dict):
        for key in value:
            flatten(value[key], path + "." + key, out)
    elif isinstance(value, list):
        for index, item in enumerate(value):
            flatten(item, "%s[%d]" % (path, index), out)
    else:
        out.append((path, bson_type(value), repr(value)))
    return out


def canonical(document):
    """A comparable form: the sorted scalar list of a document."""
    return sorted(flatten(document))


# --------------------------------------------------------------------------
# Seed data, identical on both servers.
# --------------------------------------------------------------------------

def seed(client):
    db = client[DB]
    for name in db.list_collection_names():
        db[name].drop()

    db["items"].insert_many([
        {"_id": 1, "items": [{"price": 10}, {"price": 20}, {"price": 30}]},
        {"_id": 2, "items": []},
    ])
    db["docs"].insert_many([
        {"_id": i, "n": i, "g": ("a" if i % 2 == 0 else "b"), "s": "x%d" % i}
        for i in range(6)
    ])
    db["vals"].insert_many([{"_id": i, "v": i + 1} for i in range(10)])
    db["foreign"].insert_many([
        {"_id": 1, "k": None},
        {"_id": 2},
        {"_id": 3, "k": "v"},
    ])
    db["local"].insert_many([
        {"_id": 1, "k": None},
        {"_id": 2},
        {"_id": 3, "k": "v"},
    ])
    db["arr"].insert_many([{"_id": 1, "a": [1, 2, 3]}])
    db["cnt"].insert_many([{"_id": 1, "n": 1}])
    db["geo"].insert_many([
        {"_id": 1, "loc": {"type": "Point", "coordinates": [0.0, 0.0]}},
        {"_id": 2, "loc": {"type": "Point", "coordinates": [1.0, 0.0]}},
        {"_id": 3, "loc": {"type": "Point", "coordinates": [0.0, 1.0]}},
    ])
    db["geo"].create_index([("loc", "2dsphere")])
    db["docs"].create_index([("n", 1)])
    db["stats"].insert_many([{"_id": 1, "k": "a"}, {"_id": 2, "k": "b"}])
    db["stats"].create_index([("k", 1)])
    db["val_bad"].drop()
    db.create_collection("val_bad", validator={"a": {"$type": "int"}})
    db["val_bad"].insert_many([{"_id": 1, "a": 1}])
    db["dupes"].drop()
    db["dupes"].insert_many([{"_id": 1, "a": 1}])
    db["objs"].insert_many([
        {"_id": 1, "g": "a", "o": {"a": 1}},
        {"_id": 2, "g": "b", "o": {"b": 2}},
    ])
    db["typed"].insert_many([
        {"_id": 1, "i": 1, "l": Int64(2), "d": 1.5, "s": "x"},
    ])


# --------------------------------------------------------------------------
# One case = one measurement.
# --------------------------------------------------------------------------

def run(client, case):
    db = client["admin"] if case["kind"] == "admin_agg" else client[case.get("db", DB)]
    if case["kind"] == "agg":
        body = {"aggregate": case["collection"], "pipeline": case["pipeline"],
                "cursor": {}}
    elif case["kind"] == "admin_agg":
        body = {"aggregate": 1, "pipeline": case["pipeline"], "cursor": {}}
    elif case["kind"] == "admin_agg":
        body = {"aggregate": 1, "pipeline": case["pipeline"], "cursor": {}}
    elif case["kind"] == "find":
        body = {"find": case["collection"], "filter": case["filter"]}
        if case.get("limit"):
            body["limit"] = case["limit"]
        for key, value in case.get("extra", {}).items():
            body[key] = value
    else:
        body = dict(case["body"])
    try:
        reply = db.command(body)
    except Exception as exc:  # noqa: BLE001 - the error IS the measurement
        return {"kind": "error", "code": getattr(exc, "code", None),
                "code_name": getattr(exc, "code_name", None),
                "message": str(exc).split(", full error:")[0][:200]}
    if case["kind"] in ("agg", "admin_agg"):
        docs = list(reply.get("cursor", {}).get("firstBatch", []))
    elif case["kind"] == "find":
        docs = list(reply.get("cursor", {}).get("firstBatch", []))
    else:
        docs = [reply]
    return {"kind": "ok", "docs": docs}


# Fields that name the SERVER, not the data. mongod reports its own hostname
# in $collStats; KryptonDB cannot report mongod's, so comparing them would
# measure the machine, not the software.
VOLATILE = ("$.host", "$.localTime", "$.info.uuid", "$.uuid",
            # the id mongod assigned to the document that failed validation:
            # a per-insert identity that can never be equal by construction
            "$.writeErrors[0].errInfo.failingDocumentId")


def _subtree_kind(flat, path):
    """The BSON type of the DOCUMENT that stands where a scalar stands on the
    other server, or None when the path is simply absent.

    flat is the side that does NOT have the exact path: it may still have the
    document's members one level down.
    """
    prefix = path + "."
    if any(p.startswith(prefix) for p in flat):
        return "document"
    return None


def _sorted_docs(docs, sort_key=None):
    """Keyed by _id when every document has one, so a value comparison is not
    confused by the ORDER of the replies; order is compared on its own.

    sort_key names a field to key by instead, for the replies that carry no
    _id (an $indexStats document names its index, not an id). MongoDB does not
    specify the order of $indexStats, and it differs between two collections
    with the same indexes, so the case that uses it compares order-free."""
    if sort_key and all(isinstance(d, dict) and sort_key in d for d in docs):
        return sorted(docs, key=lambda d: repr(d[sort_key]))
    if all(isinstance(d, dict) and "_id" in d for d in docs):
        return sorted(docs, key=lambda d: repr(d["_id"]))
    return docs


def order_key(docs):
    """The order the reply came back in, as a comparable list."""
    return [repr(d.get("_id")) if isinstance(d, dict) else repr(d) for d in docs]


def compare(left, right, focus=None, focus_skip_order=False, sort_key=None,
             type_only_value=None):
    """('agree' | 'values-differ' | 'types-differ' | 'one-refuses', detail).

    focus, when given, is a list of path prefixes; only paths under them
    are compared. A case that is about one field must not report a
    difference in a field the two servers have no reason to share.

    type_only_value, when given, is a list of paths whose VALUE cannot
    agree by construction -- the wall clock, say. Their TYPE is still
    compared, so a server that answered with a string instead of a date
    would still be caught; only the value is excused. Without this the
    verdict of such a case flips between runs, and a record whose counts
    move on every run is not a measurement.
    """
    if left["kind"] == "error" or right["kind"] == "error":
        if left["kind"] == "error" and right["kind"] == "error":
            if left["code"] == right["code"]:
                return "agree", "both refused with code %s" % left["code"]
            return "one-refuses", ("both refused, different codes: mongod %s / kryptondb %s"
                                   % (left["code"], right["code"]))
        bad, good = (left, right) if left["kind"] == "error" else (right, left)
        return "one-refuses", ("mongod refused with code %s" % bad["code"]
                               if left["kind"] == "error" else
                               "kryptondb refused with code %s" % bad["code"])
    left_docs, right_docs = left["docs"], right["docs"]
    if len(left_docs) != len(right_docs):
        return "values-differ", "document count: mongod %d, kryptondb %d" % (
            len(left_docs), len(right_docs))
    for ldoc, rdoc in zip(_sorted_docs(left_docs, sort_key),
                         _sorted_docs(right_docs, sort_key)):
        lflat = dict((path, (kind, value)) for path, kind, value in flatten(ldoc))
        rflat = dict((path, (kind, value)) for path, kind, value in flatten(rdoc))
        for path in sorted(set(lflat) | set(rflat)):
            if path in VOLATILE:
                continue
            if focus and not any(path.startswith(prefix) for prefix in focus):
                continue
            if path not in lflat:
                kind = _subtree_kind(lflat, path)
                if kind is not None:
                    return "types-differ", "%s: mongod %s vs kryptondb %s" % (
                        path, kind, lflat[path][0])
                return "values-differ", "%s: only kryptondb has it" % path
            if path not in rflat:
                kind = _subtree_kind(rflat, path)
                if kind is not None:
                    return "types-differ", "%s: mongod %s vs kryptondb %s" % (
                        path, lflat[path][0], kind)
                return "values-differ", "%s: only mongod has it" % path
            lkind, lvalue = lflat[path]
            rkind, rvalue = rflat[path]
            if lkind != rkind:
                return "types-differ", "%s: mongod %s vs kryptondb %s (%s | %s)" % (
                    path, lkind, rkind, lvalue, rvalue)
            if lvalue != rvalue:
                if type_only_value and path in type_only_value:
                    # The value cannot agree by construction (the wall
                    # clock); the type above already agreed.
                    continue
                return "values-differ", "%s: mongod %s vs kryptondb %s" % (
                    path, lvalue, rvalue)
    if order_key(left_docs) != order_key(right_docs) and not focus_skip_order:
        return "order-differs", ("reply order: mongod %s vs kryptondb %s"
                                 % (order_key(left_docs), order_key(right_docs)))
    return "agree", "%d document(s) identical, values and types" % len(left_docs)


def show(reply):
    if reply["kind"] == "error":
        return "error code=%s %s %s" % (reply["code"], reply["code_name"] or "",
                                        reply["message"])
    return repr(reply["docs"])[:220]


# --------------------------------------------------------------------------
# The cases. Every one is traceable to a row in the repository's own docs.
# --------------------------------------------------------------------------

def cases():
    out = []

    def add(item, section, title, case):
        case = dict(case)
        case["_item"] = item
        case["_section"] = section
        case["_title"] = title
        out.append(case)

    agg = lambda coll, pipe: {"kind": "agg", "collection": coll, "pipeline": pipe}
    find = lambda coll, filt, **kw: dict({"kind": "find", "collection": coll,
                                          "filter": filt}, **kw)

    # ---- research-9.0 section 1.1: the $group count fast path ----------
    add("S1.1", "research-9.0 1.1", "$group count fast path, _id null",
        agg("cnt", [{"$group": {"_id": None, "n": {"$sum": 1}}}]))
    add("S1.1", "research-9.0 1.1", "$group count fast path, _id 1",
        agg("cnt", [{"$group": {"_id": 1, "n": {"$sum": 1}}}]))
    add("S1.1", "research-9.0 1.1", "$group count fast path, _id 'x'",
        agg("cnt", [{"$group": {"_id": "x", "n": {"$sum": 1}}}]))
    add("S1.1", "research-9.0 1.1", "$group with $count accumulator",
        agg("cnt", [{"$group": {"_id": None, "c": {"$count": {}}}}]))
    add("S1.1", "research-9.0 1.1", "$group count fast path with a trailing $project",
        agg("cnt", [{"$group": {"_id": None, "n": {"$sum": 1}}}, {"$project": {"n": 1}}]))
    add("S1.1", "research-9.0 1.1", "$group with a non-constant _id",
        dict(agg("docs", [{"$group": {"_id": "$g", "n": {"$sum": 1}}}]),
             order_not_specified=True))

    # ---- research-9.0 section 1.2: the 2dsphere distance formula --------
    add("S1.2", "research-9.0 1.2",
        "$geoNear distance, GeoJSON near, identical point",
        agg("geo", [{"$geoNear": {"near": {"type": "Point",
                                           "coordinates": [0.0, 0.0]},
                                  "key": "loc", "distanceField": "d",
                                  "spherical": True}}]))
    add("S1.2", "research-9.0 1.2",
        "$geoNear distance, GeoJSON near, one degree apart",
        agg("geo", [{"$geoNear": {"near": {"type": "Point",
                                           "coordinates": [1.0, 0.0]},
                                  "key": "loc", "distanceField": "d",
                                  "spherical": True}}]))
    add("S1.2", "research-9.0 1.2",
        "$geoNear distance, LEGACY near, identical point",
        agg("geo", [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                  "distanceField": "d", "spherical": True}}]))
    add("S1.2", "research-9.0 1.2",
        "$geoNear distance, LEGACY near, one degree apart",
        agg("geo", [{"$geoNear": {"near": [1.0, 0.0], "key": "loc",
                                  "distanceField": "d", "spherical": True}}]))
    add("S1.2", "research-9.0 1.2", "$nearSphere maxDistance 0 against a coincident point",
        find("geo", {"loc": {"$nearSphere": {"$geometry": {"type": "Point",
                                                           "coordinates": [0.0, 0.0]},
                                            "$maxDistance": 0}}}))
    add("S1.2", "research-9.0 1.2", "$near maxDistance 0 against a coincident point",
        find("geo", {"loc": {"$near": [0.0, 0.0], "$maxDistance": 0}}))

    # ---- research-9.0 section 1.3: $percentile / $median ---------------
    add("S1.3", "research-9.0 1.3", "$percentile p 0.5 with method approximate",
        agg("vals", [{"$group": {"_id": None, "p": {"$percentile": {"input": "$v",
                                                                     "p": [0.5],
                                                                     "method": "approximate"}}}}]))
    add("S1.3", "research-9.0 1.3", "$percentile p 25 (percent scale)",
        agg("vals", [{"$group": {"_id": None, "p": {"$percentile": {"input": "$v",
                                                                     "p": [25],
                                                                     "method": "approximate"}}}}]))
    add("S1.3", "research-9.0 1.3", "$percentile without a method",
        agg("vals", [{"$group": {"_id": None, "p": {"$percentile": {"input": "$v",
                                                                     "p": [0.5]}}}}]))
    add("S1.3", "research-9.0 1.3", "$median with method approximate",
        agg("vals", [{"$group": {"_id": None, "p": {"$median": {"input": "$v",
                                                                "method": "approximate"}}}}]))
    add("S1.3", "research-9.0 1.3", "$median without a method",
        agg("vals", [{"$group": {"_id": None, "p": {"$median": {"input": "$v"}}}}]))

    # ---- research-9.0 section 2: missing expression operators ----------
    for name, expression in (
            ("$similarityCosine", {"$similarityCosine": ["$v", "$v"]}),
            ("$setIsSubset", {"$setIsSubset": [["$s"], ["$s"]]}),
            ("$in", {"$in": ["$s", ["x0", "x1"]]}),
            ("$rand", {"$rand": {}}),  # unstable: only the type is comparable
            # $currentDate answers with the wall clock, and the two servers
            # read it a moment apart: the value measures the machine, not the
            # software, so only the type is comparable.
            ("$currentDate", {"$currentDate": {}}),
            ("$convert to array", {"$convert": {"input": "$a", "to": "array"}}),
            ("$convert to object", {"$convert": {"input": "$a", "to": "object"}}),
    ):
        case = agg("typed", [{"$project": {"x": expression}}])
        if name == "$rand":
            case["random"] = True
        if name == "$currentDate":
            # The wall clock: the value cannot agree (the two servers read
            # it a moment apart), but the TYPE must.
            case["type_only_value"] = ["$.x"]
        add("S2", "research-9.0 2", "expression %s" % name, case)
    add("S2", "research-9.0 2", "$mergeObjects inside $setWindowFields",
        agg("objs", [{"$setWindowFields": {
            "partitionBy": "$g", "sortBy": {"_id": 1},
            "output": {"o": {"$mergeObjects": "$o"}}}}]))
    add("S2", "research-9.0 2", "$mergeObjects with object inputs",
        agg("objs", [{"$project": {"o": {"$mergeObjects": ["$o", {"z": 1}]}}}]))

    # ---- research-9.0 section 3: missing commands -----------------------
    add("S3", "research-9.0 3", "the features command",
        {"kind": "cmd", "body": {"features": 1}})
    add("S3", "research-9.0 3", "the dbCheck command",
        {"kind": "cmd", "body": {"dbCheck": "docs"}})
    add("S3", "research-9.0 3", "the getDatabaseVersion command",
        {"kind": "cmd", "body": {"getDatabaseVersion": 1}})

    # ---- research-9.0 section 4: find min/max --------------------------
    add("S4", "research-9.0 4", "find with min and max and a key-pattern hint",
        find("docs", {}, extra={"min": {"n": 4}, "max": {"n": 7},
                                "hint": {"n": 1}, "sort": {"n": 1}}))
    add("S4", "research-9.0 4", "find with min and max and a named hint",
        find("docs", {}, extra={"min": {"n": 4}, "max": {"n": 7},
                                "hint": "n_1", "sort": {"n": 1}}))
    add("S4", "research-9.0 4", "find with min and max and no hint",
        find("docs", {}, extra={"min": {"n": 4}, "max": {"n": 7}}))
    add("S4", "research-9.0 4", "find with a non-document max",
        find("docs", {}, extra={"max": 5}))

    # ---- research-9.0 section 5: BSON types ---------------------------
    add("S5", "research-9.0 5", "$group $count accumulator type",
        agg("docs", [{"$group": {"_id": None, "c": {"$count": {}}}}]))
    add("S5", "research-9.0 5", "$bucket count type",
        agg("docs", [{"$bucket": {"groupBy": "$n", "boundaries": [0, 3, 6],
                                  "default": "other"}}]))
    add("S5", "research-9.0 5", "$bucketAuto count type",
        agg("docs", [{"$bucketAuto": {"groupBy": "$n", "buckets": 2}}]))
    add("S5", "research-9.0 5", "$collStats storageStats types",
        dict(agg("stats", [{"$collStats": {"storageStats": {}}}]),
             focus=["$.storageStats.size", "$.storageStats.count",
                    "$.storageStats.avgObjSize"]))
    add("S5", "research-9.0 5",
        "$collStats storageSize and totalIndexSize (engine accounting)",
        dict(agg("stats", [{"$collStats": {"storageStats": {}}}]),
             focus=["$.storageStats.storageSize",
                    "$.storageStats.totalIndexSize"]))
    add("S5", "research-9.0 5", "$collStats latencyStats types",
        dict(agg("stats", [{"$collStats": {"latencyStats": {}}}]),
             focus=["$.latencyStats.commands.latency",
                    "$.latencyStats.commands.ops",
                    "$.latencyStats.reads.latency",
                    "$.latencyStats.writes.latency"]))
    add("S5", "research-9.0 5", "$indexStats accesses.ops type",
        dict(agg("stats", [{"$indexStats": {}}]), focus=["$.accesses.ops"]))
    add("S5", "research-9.0 5", "$collStats count type",
        dict(agg("stats", [{"$collStats": {"count": {}}}]), focus=["$.count"]))

    # ---- research-9.0 section 6: introspection stages ------------------
    add("S6", "research-9.0 6", "$currentOp on admin",
        {"kind": "admin_agg", "pipeline": [{"$currentOp": {}}]})
    add("S6", "research-9.0 6", "$currentOp with an unknown option",
        {"kind": "admin_agg", "pipeline": [{"$currentOp": {"bogusOption": 1}}]})
    add("S6", "research-9.0 6", "$planCacheStats on admin",
        {"kind": "admin_agg", "pipeline": [{"$planCacheStats": {}}]})
    add("S6", "research-9.0 6", "$listClusterCatalog on admin",
        {"kind": "admin_agg", "pipeline": [{"$listClusterCatalog": {}}],
         "focus": ["$.ns", "$.db", "$.type"]})
    add("S6", "research-9.0 6", "$listCatalog on admin",
        {"kind": "admin_agg", "pipeline": [{"$listCatalog": {}}]})
    add("S6", "research-9.0 6", "$indexStats with a trailing $project",
        dict(agg("stats", [{"$indexStats": {}}, {"$project": {"name": 1}}]),
             sort_key="name", order_not_specified=True))
    add("S6", "research-9.0 6", "$collStats with a trailing $match",
        agg("stats", [{"$collStats": {"count": {}}},
                      {"$match": {"ns": "sm_backlog.stats"}}]))
    add("S6", "research-9.0 6", "$collStats with a trailing $project",
        agg("stats", [{"$collStats": {"count": {}}}, {"$project": {"ns": 1}}]))
    add("S6", "research-9.0 6", "$documents at collection scope",
        agg("docs", [{"$documents": []}]))

    # ---- research-9.0 section 7: semantics ----------------------------
    add("S7", "research-9.0 7", "$lookup pipeline form with a let binding a missing field",
        agg("local", [{"$lookup": {
            "from": "foreign", "let": {"lk": "$missing"},
            "pipeline": [{"$match": {"$expr": {"$eq": ["$k", "$$lk"]}}}],
            "as": "out"}}]))
    add("S7", "research-9.0 7", "$lookup pipeline form with a let binding an erroring expression",
        agg("local", [{"$lookup": {
            "from": "foreign", "let": {"lk": {"$add": [1, "notanumber"]}},
            "pipeline": [{"$match": {"$expr": {"$eq": ["$k", "$$lk"]}}}],
            "as": "out"}}]))
    add("S7", "research-9.0 7", "$trim with 4097 chars",
        agg("typed", [{"$project": {"x": {"$trim": {"input": "  x  ",
                                                    "chars": " " * 4097}}}}]))
    add("S7", "research-9.0 7", "$ltrim with 4097 chars",
        agg("typed", [{"$project": {"x": {"$ltrim": {"input": "  x  ",
                                                     "chars": " " * 4097}}}}]))
    add("S7", "research-9.0 7", "$rtrim with 4097 chars",
        agg("typed", [{"$project": {"x": {"$rtrim": {"input": "  x  ",
                                                     "chars": " " * 4097}}}}]))
    add("S7", "research-9.0 7", "$hash with a bad algorithm",
        agg("typed", [{"$project": {"x": {"$hash": {"input": "x",
                                                    "algorithm": "bogus"}}}}]))
    add("S7", "research-9.0 7", "$hexHash with a bad algorithm",
        agg("typed", [{"$project": {"x": {"$hexHash": {"input": "x",
                                                      "algorithm": "bogus"}}}}]))
    add("S7", "research-9.0 7", "$meta with an unknown field",
        agg("typed", [{"$project": {"x": {"$meta": "bogusValue"}}}]))
    add("S7", "research-9.0 7", "$meta searchRootDocumentId",
        agg("typed", [{"$project": {"x": {"$meta": "searchRootDocumentId"}}}]))
    add("S7", "research-9.0 7", "$sampleRate as an expression",
        agg("typed", [{"$project": {"x": {"$sampleRate": {"rate": 1.0}}}}]))
    add("S7", "research-9.0 7", "$sampleRate as a query predicate",
        find("typed", {"$sampleRate": {"rate": "notanumber"}}))
    add("S7", "research-9.0 7", "$covariancePop inside $group",
        agg("docs", [{"$group": {"_id": "$g",
                                 "c": {"$covariancePop": ["$n", "$n"]}}}]))
    add("S7", "research-9.0 7", "an unknown update modifier",
        {"kind": "cmd", "body": {"update": "docs",
                                 "updates": [{"q": {"n": 0},
                                              "u": {"$bogus": {"a": 1}}}]}})
    add("S7", "research-9.0 7", "$group output order on equal keys",
        dict(agg("docs", [{"$group": {"_id": "$g", "n": {"$sum": 1}}}]),
             order_not_specified=True))
    add("S7", "research-9.0 7", "$median approximate output type",
        agg("vals", [{"$group": {"_id": None, "p": {"$median": {"input": "$v",
                                                                "method": "approximate"}}}}]))
    add("S7", "research-9.0 7", "$geoNear with legacy coordinates",
        agg("geo", [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                  "distanceField": "d"}}]))
    add("S7", "research-9.0 7", "$geoNear with a legacy array against a 2d index",
        agg("geo2d", [{"$geoNear": {"near": [0.0, 0.0], "key": "p2",
                                    "distanceField": "d"}}]))

    # ---- research-9.0 section 8: schema validation --------------------
    add("S7", "research-9.0 7", "a time-series measurement's shape",
        {"kind": "cmd", "body": {"find": "ts_ok", "filter": {}}})
    add("S8", "research-9.0 8", "validationAction errorAndLog",
        {"kind": "cmd", "body": {"create": "val_action",
                                 "validator": {"a": {"$type": "int"}},
                                 "validationAction": "errorAndLog"}})
    add("S8", "research-9.0 8", "validationLevel constraint",
        {"kind": "cmd", "body": {"create": "val_level",
                                 "validator": {"a": {"$type": "int"}},
                                 "validationLevel": "constraint"}})

    # ---- writeErrors[].errInfo (nf-audit residual 8) --------------------
    add("S7", "nf-audit 8", "writeErrors for a document-validation failure",
        {"kind": "cmd", "body": {"insert": "val_bad",
                                 "documents": [{"b": 1}]}})
    add("S7", "nf-audit 8", "the validator collection's own definition",
        {"kind": "cmd", "body": {"listCollections": 1, "filter": {"name": "val_bad"}}})
    add("S7", "nf-audit 8", "writeErrors for a duplicate key",
        {"kind": "cmd", "body": {"insert": "dupes",
                                 "documents": [{"_id": 1, "a": 1}]}})
    add("S7", "nf-audit 8", "an immutable _id update",
        {"kind": "cmd", "body": {"update": "dupes",
                                 "updates": [{"q": {"_id": 1},
                                              "u": {"$set": {"_id": 2}}}]}})

    # ---- time-series rules (research-9.0 7) --------------------------
    add("S7", "research-9.0 7", "a time-series timeField starting with $",
        {"kind": "cmd", "body": {"create": "ts_bad",
                                 "timeseries": {"timeField": "$t"}}})
    add("S7", "research-9.0 7", "a time-series metaField starting with $",
        {"kind": "cmd", "body": {"create": "ts_bad_meta",
                                 "timeseries": {"timeField": "t",
                                                "metaField": "$m"}}})
    add("S7", "research-9.0 7", "a time-series index named _id_",
        {"kind": "cmd", "body": {"createIndexes": "ts_ok",
                                 "indexes": [{"key": {"t": 1},
                                              "name": "_id_"}]}})
    add("S7", "research-9.0 7", "a time-series index named t_1",
        {"kind": "cmd", "body": {"createIndexes": "ts_ok",
                                 "indexes": [{"key": {"t": 1},
                                              "name": "t_1"}]}})

    # ---- the hello fields the stale-doc list names ---------------------
    add("S10", "research-9.0 4", "the hello reply's wire and message limits",
        {"kind": "cmd", "body": {"hello": 1},
         "focus": ["$.maxWireVersion", "$.maxMessageSizeBytes", "$.maxBsonObjectSize"]})
    add("S10", "research-9.0 4", "the hello reply's isWritablePrimary",
        {"kind": "cmd", "body": {"hello": 1},
         "focus": ["$.isWritablePrimary", "$.ismaster"]})

    # ---- the expression path resolver's array descent (B1) -------------
    add("B1", "roadmap B1", "$project through an array of documents",
        agg("items", [{"$project": {"x": "$items.price"}}]))
    add("B1", "roadmap B1", "$project through an array of scalars",
        agg("arr", [{"$project": {"x": "$a"}}]))
    add("B1", "roadmap B1", "$project one level into an array of documents",
        agg("items", [{"$project": {"x": "$items.price", "_id": 0}}]))

    # ---- the query matcher's missing-field comparison (post-1.0.0 #1) --
    add("B14", "post-1.0.0 #1", "comparison against a missing field",
        find("typed", {"missing": None}))
    add("B14", "post-1.0.0 #1", "comparison against a missing field, $eq",
        find("typed", {"missing": {"$eq": None}}))
    add("B14", "post-1.0.0 #1", "comparison against a missing field, $gt",
        find("typed", {"missing": {"$gt": 0}}))

    return out


def setup_extra(client):
    """Cases that need a collection to exist in a particular shape."""
    db = client[DB]
    for name in ("ts_ok", "ts_bad", "ts_bad_meta"):
        try:
            db[name].drop()
        except Exception:  # noqa: BLE001
            pass
    db.create_collection("ts_ok", timeseries={"timeField": "t"})
    # A measurement with an EXPLICIT _id: the two servers must return the
    # same values, and an _id the client chose is the same on both.
    db["ts_ok"].insert_many([
        {"_id": 1, "t": datetime.datetime(2024, 1, 1), "v": 7},
    ])
    db["geo2d"].drop()
    db["geo2d"].insert_many([
        {"_id": 1, "p2": [0.0, 0.0]},
        {"_id": 2, "p2": [1.0, 0.0]},
    ])
    db["geo2d"].create_index([("p2", "2d")])


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo-port", type=int, default=27099)
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    args = ap.parse_args()

    mongo = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.mongo_port,
                        serverSelectionTimeoutMS=8000, socketTimeoutMS=45000)
    kdb = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.kryptondb_port,
                      serverSelectionTimeoutMS=8000, socketTimeoutMS=45000)

    for client in (mongo, kdb):
        seed(client)
        setup_extra(client)

    print("=== REFERENCE mongod %s" % mongo.admin.command("buildInfo").get("version"))
    print("=== REFERENCE kryptondb %s" % kdb.admin.command("buildInfo").get("version"))

    counts = {"agree": 0, "values-differ": 0, "types-differ": 0,
              "one-refuses": 0, "random-value": 0}
    for case in cases():
        left = run(mongo, case)
        right = run(kdb, case)
        verdict, detail = compare(left, right, case.get("focus"),
                                   bool(case.get("order_not_specified")),
                                   case.get("sort_key"),
                                   case.get("type_only_value"))
        if case.get("random") and verdict == "values-differ":
            verdict = "random-value"

        counts[verdict] = counts.get(verdict, 0) + 1
        print("=== CASE %s | %s | %s" % (case["_item"], case["_section"], case["_title"]))
        print("    verdict: %s" % verdict)
        print("    detail : %s" % detail)
        print("    mongod    : %s" % show(left))
        print("    kryptondb : %s" % show(right))

    print("=== SUMMARY")
    for key in sorted(counts):
        print("    %-14s %d" % (key, counts[key]))

    for client in (mongo, kdb):
        try:
            client.drop_database(DB)
        except Exception:  # noqa: BLE001
            pass
    mongo.close()
    kdb.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
