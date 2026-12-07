#!/usr/bin/env python3
"""Probe the shape of an expression failure on mongod and on KryptonDB.

mongod words an expression failure by the moment it raised it (probed on
mongod 8.3.9 and mongod 9.0.8, 2026-12-07):

  * a CONSTANT expression is folded by the optimizer before the pipeline
    runs: "Failed to optimize pipeline :: caused by :: <reason>", and the
    command fails even when the collection is empty;
  * an expression that reads the document fails while it runs:
    "Executor error during aggregate command on namespace: <ns> :: caused
    by :: <reason>";
  * a specification mongod refuses to parse is refused in the stage's own
    shape: "Invalid $project :: caused by :: <reason>", and bare in the
    stages mongod does not validate ("$match"'s "$expr", "$replaceWith");
  * a metadata the query cannot have is bare.

The probe runs every case against mongod 8.3.9, mongod 9.0.8 and KryptonDB
and writes what each answered. The checker re-derives the verdict from the
raw output.

Usage:
  probe_expression_errors.py [--mongo-port 27099] [--mongo9-port 27100]
                             [--kryptondb-port 27199]
"""
from __future__ import annotations

import argparse

from pymongo import MongoClient

ASIN = {"$asin": 2}
ASIN_FIELD = {"$asin": "$x"}
TRIM_BIG = {"$trim": {"input": "abc", "chars": "x" * 4097}}

# (title, pipeline, needs a document)
CASES = [
    # -- the unknown operator, per stage --
    ("unknown operator in $project", [{"$project": {"a": {"$sampleRate": 0.5}}}], True),
    ("unknown operator in $addFields", [{"$addFields": {"a": {"$sampleRate": 0.5}}}], True),
    ("unknown operator in $set", [{"$set": {"a": {"$sampleRate": 0.5}}}], True),
    ("unknown operator in $match's $expr", [{"$match": {"$expr": {"$sampleRate": 0.5}}}], True),
    ("unknown operator in $replaceWith", [{"$replaceWith": {"$sampleRate": 0.5}}], True),
    ("unknown accumulator in $group", [{"$group": {"_id": None, "a": {"$sampleRate": 1}}}], True),
    # -- an unsupported $meta field --
    ("$meta with an unknown field in $project", [{"$project": {"a": {"$meta": "bogus"}}}], True),
    ("$meta with an unknown field in $addFields", [{"$addFields": {"a": {"$meta": "bogus"}}}], True),
    ("$meta with an unknown field in $match's $expr", [{"$match": {"$expr": {"$meta": "bogus"}}}], True),
    # -- a metadata the query cannot have --
    ("$meta searchRootDocumentId", [{"$project": {"a": {"$meta": "searchRootDocumentId"}}}], True),
    ("$meta textScore without a text query", [{"$project": {"a": {"$meta": "textScore"}}}], True),
    # -- $hash and $serializeEJSON --
    ("$hash with a non-object argument", [{"$project": {"a": {"$hash": "abc"}}}], True),
    ("$hash without an input", [{"$project": {"a": {"$hash": {"algorithm": "md5"}}}}], True),
    ("$hash with a bad algorithm", [{"$project": {"a": {"$hash": {"input": "abc", "algorithm": "bogus"}}}}], True),
    ("$serializeEJSON with a non-object argument", [{"$project": {"a": {"$serializeEJSON": "abc"}}}], True),
    # -- $function --
    ("$function without a body", [{"$project": {"a": {"$function": {"args": [], "lang": "js"}}}}], True),
    # -- a constant failure: the optimizer's --
    ("a constant failure in $project", [{"$project": {"a": ASIN}}], True),
    ("a constant failure in $addFields", [{"$addFields": {"a": ASIN}}], True),
    ("a constant failure in $set", [{"$set": {"a": ASIN}}], True),
    ("a constant failure in $replaceWith", [{"$replaceWith": ASIN}], True),
    ("a constant failure in $group's accumulator", [{"$group": {"_id": None, "a": {"$sum": ASIN}}}], True),
    ("a constant failure in $bucket's groupBy", [{"$bucket": {"groupBy": ASIN, "boundaries": [0, 10]}}], True),
    ("a constant failure in $match's $expr", [{"$match": {"$expr": ASIN}}], True),
    ("a constant failure inside a field expression", [{"$project": {"a": {"$add": ["$x", ASIN]}}}], True),
    ("a constant failure with no document to read", [{"$project": {"a": ASIN}}], False),
    ("a constant divide by zero", [{"$project": {"a": {"$divide": [1, 0]}}}], True),
    ("a constant $toDecimal failure", [{"$project": {"a": {"$toDecimal": "abc"}}}], True),
    ("a constant trim over 4096 bytes", [{"$project": {"a": TRIM_BIG}}], True),
    # -- a runtime failure: the executor's --
    ("a runtime failure in $project", [{"$project": {"a": ASIN_FIELD}}], True),
    ("a runtime failure in $addFields", [{"$addFields": {"a": ASIN_FIELD}}], True),
    ("a runtime failure in $set", [{"$set": {"a": ASIN_FIELD}}], True),
    ("a runtime failure in $replaceWith", [{"$replaceWith": ASIN_FIELD}], True),
    ("a runtime failure in $match's $expr", [{"$match": {"$expr": ASIN_FIELD}}], True),
    ("a runtime divide by zero", [{"$project": {"a": {"$divide": ["$x", 0]}}}], True),
]



# The operators mongod's optimizer folds, and the CONSTANT argument that
# witnesses it: the argument makes the operator fail, and the shape of the
# failure says whether mongod folded it ("Failed to optimize pipeline") or
# ran it ("Executor error"). Measured on mongod 8.3.9 and mongod 9.0.8.
FOLD_CASES = [
    ("$abs", "x"),
    ("$acos", "x"),
    ("$acosh", "x"),
    ("$add", "x"),
    ("$arrayElemAt", [1, 2]),
    ("$arrayToObject", "x"),
    ("$asin", "x"),
    ("$asinh", "x"),
    ("$atan", "x"),
    ("$atan2", ["x", 1]),
    ("$atanh", "x"),
    ("$binarySize", 1),
    ("$bitAnd", "x"),
    ("$bitNot", "x"),
    ("$bitOr", "x"),
    ("$bitXor", "x"),
    ("$bsonSize", "x"),
    ("$ceil", "x"),
    ("$concat", 1),
    ("$concatArrays", "x"),
    ("$convert", {"input": "abc", "to": "decimal"}),
    ("$cos", "x"),
    ("$cosh", "x"),
    ("$dateAdd", {"startDate": "abc", "unit": "day", "amount": 1}),
    ("$dateDiff", {"startDate": "abc", "endDate": "abc", "unit": "day"}),
    ("$dateFromString", {"dateString": "abc"}),
    ("$dateToString", {"date": "abc", "format": "%Y"}),
    ("$dayOfMonth", "x"),
    ("$dayOfWeek", "x"),
    ("$dayOfYear", "x"),
    ("$degreesToRadians", "x"),
    ("$divide", ["x", 1]),
    ("$exp", "x"),
    ("$first", "x"),
    ("$floor", "x"),
    ("$hour", "x"),
    ("$indexOfArray", [1, 2]),
    ("$indexOfBytes", [1, 2]),
    ("$indexOfCP", [1, 2]),
    ("$isoWeek", "x"),
    ("$isoWeekYear", "x"),
    ("$last", "x"),
    ("$let", {"vars": {"x": 1}, "in": {"$divide": [1, 0]}}),
    ("$ln", "x"),
    ("$log10", "x"),
    ("$ltrim", {"input": "abc", "chars": "x" * 4097}),
    ("$mergeObjects", "x"),
    ("$millisecond", "x"),
    ("$minute", "x"),
    ("$mod", ["x", 1]),
    ("$month", "x"),
    ("$multiply", "x"),
    ("$objectToArray", "x"),
    ("$pow", ["x", 2]),
    ("$radiansToDegrees", "x"),
    ("$reverseArray", "x"),
    ("$round", "x"),
    ("$rtrim", {"input": "abc", "chars": "x" * 4097}),
    ("$second", "x"),
    ("$setDifference", [1, 2]),
    ("$setEquals", [1, 2]),
    ("$setIntersection", "x"),
    ("$setIsSubset", [1, 2]),
    ("$setUnion", "x"),
    ("$sigmoid", {"a": 1}),
    ("$sin", "x"),
    ("$sinh", "x"),
    ("$size", "x"),
    ("$slice", [1, 2]),
    ("$split", [1, 2]),
    ("$sqrt", "x"),
    ("$strLenBytes", 1),
    ("$strLenCP", 1),
    ("$subtract", ["x", 1]),
    ("$subtype", "x"),
    ("$tan", "x"),
    ("$tanh", "x"),
    ("$toArray", "x"),
    ("$toDate", "x"),
    ("$toDecimal", "x"),
    ("$toDouble", "x"),
    ("$toInt", "x"),
    ("$toLong", "x"),
    ("$toLower", {"a": 1}),
    ("$toObject", "x"),
    ("$toObjectId", "x"),
    ("$toUUID", "x"),
    ("$toUpper", {"a": 1}),
    ("$trim", {"input": "abc", "chars": "x" * 4097}),
    ("$trunc", "x"),
    ("$tsIncrement", "x"),
    ("$tsSecond", "x"),
    ("$week", "x"),
    ("$year", "x"),
]


def shape_of(message):
    """The shape mongod gave an expression failure."""
    if message.startswith("Failed to optimize pipeline"):
        return "FOLD"
    if message.startswith("Invalid $project"):
        return "SPEC"
    if message.startswith("Executor error"):
        return "RUNTIME"
    return "BARE"


def run_case(client, db, pipeline, with_doc):
    coll = db["exprerr"]
    # The collection is created explicitly: KryptonDB refuses a write into
    # a database that does not exist yet, while mongod creates one.
    if "exprerr" not in db.list_collection_names():
        db.create_collection("exprerr")
    coll.delete_many({})
    if with_doc:
        coll.insert_many([{"_id": 1, "x": 2}])
    try:
        list(coll.aggregate(pipeline, maxTimeMS=5000))
        return 0, "<no error>"
    except Exception as exc:  # pymongo raises OperationFailure
        details = getattr(exc, "details", None) or {}
        return int(getattr(exc, "code", 0) or 0), str(details.get("errmsg", exc))


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo-port", type=int, default=27099)
    ap.add_argument("--mongo9-port", type=int, default=27100)
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    args = ap.parse_args()

    servers = [
        ("mongo8", args.mongo_port),
        ("mongo9", args.mongo9_port),
        ("kdb", args.kryptondb_port),
    ]
    answers = {}
    for label, port in servers:
        client = MongoClient(
            "mongodb://127.0.0.1:%d" % port,
            directConnection=True,
            serverSelectionTimeoutMS=8000,
        )
        db = client["probeexprerr"]
        for title, pipeline, with_doc in CASES:
            code, msg = run_case(client, db, pipeline, with_doc)
            answers[(label, title)] = (code, msg)
        client.close()

    agree = 0
    differ = 0
    for title, _pipeline, _with_doc in CASES:
        print("=== CASE %s" % title)
        shapes = set()
        for label, _port in servers:
            code, msg = answers[(label, title)]
            print("    %-7s: code=%s errmsg=%s" % (label, code, msg))
            shapes.add((label, code, msg))
        mongo_shapes = {s[1:] for s in shapes if s[0] != "kdb"}
        kdb_shape = {s[1:] for s in shapes if s[0] == "kdb"}
        same = (
            len(mongo_shapes) == 1
            and len(kdb_shape) == 1
            and next(iter(mongo_shapes)) == next(iter(kdb_shape))
        )
        if same:
            agree += 1
            print("    verdict: agree")
        else:
            differ += 1
            print("    verdict: differs")
    # The operators mongod folds at optimize time.
    fold_answers = {}
    for label, port in servers:
        client = MongoClient(
            "mongodb://127.0.0.1:%d" % port,
            directConnection=True,
            serverSelectionTimeoutMS=8000,
        )
        db = client["probeexprerr"]
        for op, arg in FOLD_CASES:
            code, msg = run_case(client, db, [{"$project": {"a": {op: arg}}}], True)
            fold_answers[(label, op)] = (shape_of(msg), code, msg)
        client.close()
    for op, _arg in FOLD_CASES:
        print("=== FOLD %s" % op)
        for label, _port in servers:
            shape, code, msg = fold_answers[(label, op)]
            print("    %-7s: shape=%s code=%s errmsg=%s" % (label, shape, code, msg))
    print("=== SUMMARY")
    print("    cases: %d" % len(CASES))
    print("    agree: %d" % agree)
    print("    differ: %d" % differ)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
